//! M4：DyberPet 主题素材 → VPet 角色包（role = `custom`）转换与导入。
//!
//! DyberPet 主题结构：`pet_conf.json`（画布 width/height 与动作名映射）、`act_conf.json`（动作 → images 名 + frame_refresh）、
//! `action/action.dyberpet`（Python pickle 协议 5 的字典：`<images>_<4 位序号>` → PNG 字节）、`info/info.json`（petName 等）。
//!
//! 处理流程：
//! 1. 受限 pickle 解析（只接受字面量字典/字符串/字节串等安全 opcode，不执行任何代码）；
//! 2. 每帧 PNG 解码后放到逻辑画布底部居中（帧是按内容裁切的精灵，尺寸不一），再等比缩放为 250×250；
//! 3. 由逐帧 PNG 组装标准 APNG（IHDR + acTL + fcTL + IDAT/fdAT + IEND，无限循环）；
//! 4. 写出 VPet 角色目录：`custom.lps` + `custom/info.lps` + `custom/anim/*.png`，与 `bailong` 自定义角色同一套槽位。

use crate::settings::Shared;
use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder, RgbaImage};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use tauri::State;

const MAX_FRAMES: usize = 20000;
const MAX_FRAME_BYTES: u64 = 32 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 700 * 1024 * 1024;
const TARGET_SIZE: u32 = 250;

#[derive(Debug, Clone, Serialize)]
pub struct Imported {
    pub role: String,
    pub name: String,
    pub animations: usize,
    pub frames: usize,
    pub bytes: u64,
}

// ───────────────────────────── pickle（受限子集） ─────────────────────────────

enum Item {
    Dict(BTreeMap<String, Vec<u8>>),
    Str(String),
    Bytes(Vec<u8>),
    Mark,
}

/// 解析 DyberPet `action.dyberpet`（pickle 协议 5 的 `dict[str, bytes]` 字面量）。
/// 只实现该格式实际出现的 opcode 子集；遇到函数调用类 opcode（GLOBAL/REDUCE/BUILD 等）一律拒绝。
pub fn parse_pickle_images(data: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let err = || "桌宠动作文件（action.dyberpet）格式不受支持".to_string();
    let mut pos = 0usize;
    let mut stack: Vec<Item> = Vec::new();
    let mut total = 0u64;
    let mut frame_count = 0usize;
    let read = |pos: &mut usize, n: usize| -> Result<&[u8], String> {
        if *pos + n > data.len() {
            return Err("桌宠动作文件已损坏".into());
        }
        let slice = &data[*pos..*pos + n];
        *pos += n;
        Ok(slice)
    };
    while pos < data.len() {
        let op = data[pos];
        pos += 1;
        match op {
            0x80 => {
                // PROTO：协议版本（1 字节），只接受 <= 5
                let v = read(&mut pos, 1)?[0];
                if v > 5 {
                    return Err("桌宠动作文件 pickle 版本过新".into());
                }
            }
            0x95 => {
                // FRAME：后续 8 字节长度只是分帧提示，流本身自描述，跳过即可
                read(&mut pos, 8)?;
            }
            0x7d => stack.push(Item::Dict(BTreeMap::new())), // EMPTY_DICT
            0x28 => stack.push(Item::Mark),                   // MARK
            0x94 => {}                                        // MEMOIZE：不需要回溯引用
            0x71 => {
                read(&mut pos, 1)?;
            } // BINPUT
            0x72 => {
                read(&mut pos, 4)?;
            } // LONG_BINPUT
            0x8c => {
                // SHORT_BINUNICODE
                let n = read(&mut pos, 1)?[0] as usize;
                let s = std::str::from_utf8(read(&mut pos, n)?).map_err(|_| err())?;
                stack.push(Item::Str(s.to_owned()));
            }
            0x8d => {
                // BINUNICODE
                let n = u32::from_le_bytes(read(&mut pos, 4)?.try_into().unwrap()) as usize;
                let s = std::str::from_utf8(read(&mut pos, n)?).map_err(|_| err())?;
                stack.push(Item::Str(s.to_owned()));
            }
            0x42 => {
                // BINBYTES
                let n = u32::from_le_bytes(read(&mut pos, 4)?.try_into().unwrap()) as u64;
                if n > MAX_FRAME_BYTES {
                    return Err("桌宠动画单帧过大".into());
                }
                total += n;
                frame_count += 1;
                if frame_count > MAX_FRAMES || total > MAX_TOTAL_BYTES {
                    return Err("桌宠动画素材超出大小限制".into());
                }
                stack.push(Item::Bytes(read(&mut pos, n as usize)?.to_vec()));
            }
            0x43 => {
                // SHORT_BINBYTES
                let n = read(&mut pos, 1)?[0] as usize;
                stack.push(Item::Bytes(read(&mut pos, n)?.to_vec()));
            }
            0x75 => {
                // SETITEMS：MARK 之后交替的 key/value 写入下方字典
                let mut pairs = Vec::new();
                loop {
                    match stack.last() {
                        Some(Item::Mark) => {
                            stack.pop();
                            break;
                        }
                        Some(Item::Bytes(_)) => {
                            let Some(Item::Bytes(value)) = stack.pop() else { unreachable!() };
                            let Some(Item::Str(key)) = stack.pop() else {
                                return Err(err());
                            };
                            pairs.push((key, value));
                        }
                        _ => return Err(err()),
                    }
                }
                pairs.reverse();
                let Some(Item::Dict(dict)) = stack.last_mut() else {
                    return Err(err());
                };
                for (k, v) in pairs {
                    dict.insert(k, v);
                }
            }
            0x73 => {
                // SETITEM
                let Some(Item::Bytes(value)) = stack.pop() else {
                    return Err(err());
                };
                let Some(Item::Str(key)) = stack.pop() else {
                    return Err(err());
                };
                let Some(Item::Dict(dict)) = stack.last_mut() else {
                    return Err(err());
                };
                dict.insert(key, value);
            }
            0x2e => break, // STOP
            _ => return Err(err()),
        }
    }
    match stack.into_iter().next() {
        Some(Item::Dict(dict)) if !dict.is_empty() => Ok(dict),
        _ => Err("桌宠动作文件为空".into()),
    }
}

// ───────────────────────────── APNG 组装 ─────────────────────────────

fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        *slot = c;
    }
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc = table[((crc ^ byte as u32) & 0xff) as usize] ^ (crc >> 8);
    }
    crc ^ 0xffff_ffff
}

fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend((data.len() as u32).to_be_bytes());
    out.extend(kind);
    out.extend(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend(kind);
    crc_input.extend(data);
    out.extend(crc32(&crc_input).to_be_bytes());
}

/// 取 PNG 的宽高与全部 IDAT 数据（逐帧已是独立完整 PNG）。
fn png_parts(png: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if png.len() < 8 || &png[..8] != b"\x89PNG\r\n\x1a\n" {
        return Err("桌宠动画帧不是有效 PNG".into());
    }
    let mut pos = 8usize;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut idat = Vec::new();
    while pos + 12 <= png.len() {
        let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
        let kind = &png[pos + 4..pos + 8];
        let body = png.get(pos + 8..pos + 8 + len).ok_or("桌宠动画帧 PNG 已损坏")?;
        match kind {
            b"IHDR" if len >= 8 => {
                width = u32::from_be_bytes(body[0..4].try_into().unwrap());
                height = u32::from_be_bytes(body[4..8].try_into().unwrap());
            }
            b"IDAT" => idat.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        pos += 12 + len;
    }
    if width == 0 || height == 0 || idat.is_empty() {
        return Err("桌宠动画帧 PNG 缺少图像数据".into());
    }
    Ok((width, height, idat))
}

/// 用同尺寸的逐帧 PNG 组装无限循环 APNG。
pub fn assemble_apng(frames: &[Vec<u8>], delay_ms: u16) -> Result<Vec<u8>, String> {
    let first = frames.first().ok_or("动画没有帧")?;
    let (width, height, _) = png_parts(first)?;
    let mut parsed = Vec::with_capacity(frames.len());
    for frame in frames {
        let (w, h, data) = png_parts(frame)?;
        if (w, h) != (width, height) {
            return Err("桌宠动画各帧尺寸不一致".into());
        }
        parsed.push(data);
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend(width.to_be_bytes());
    ihdr.extend(height.to_be_bytes());
    ihdr.extend([8, 6, 0, 0, 0]); // 8bit RGBA，无隔行
    push_chunk(&mut out, b"IHDR", &ihdr);
    let mut actl = Vec::with_capacity(8);
    actl.extend((parsed.len() as u32).to_be_bytes());
    actl.extend(0u32.to_be_bytes()); // num_plays = 0 无限循环
    push_chunk(&mut out, b"acTL", &actl);
    let mut seq = 0u32;
    let delay = delay_ms.max(20);
    let mut fctl = |seq: u32| -> Vec<u8> {
        let mut v = Vec::with_capacity(26);
        v.extend(seq.to_be_bytes());
        v.extend(width.to_be_bytes());
        v.extend(height.to_be_bytes());
        v.extend(0u32.to_be_bytes());
        v.extend(0u32.to_be_bytes());
        v.extend(delay.to_be_bytes());
        v.extend(1000u16.to_be_bytes());
        v.push(0); // dispose_op = NONE
        v.push(0); // blend_op = SOURCE
        v
    };
    let f0 = fctl(seq);
    seq += 1;
    push_chunk(&mut out, b"fcTL", &f0);
    push_chunk(&mut out, b"IDAT", &parsed[0]);
    for data in parsed.iter().skip(1) {
        let ctl = fctl(seq);
        seq += 1;
        push_chunk(&mut out, b"fcTL", &ctl);
        let mut fdat = Vec::with_capacity(4 + data.len());
        fdat.extend(seq.to_be_bytes());
        fdat.extend_from_slice(data);
        seq += 1;
        push_chunk(&mut out, b"fdAT", &fdat);
    }
    push_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

// ───────────────────────────── 主题解析与转换 ─────────────────────────────

pub struct Theme {
    pub name: String,
    pub canvas: (u32, u32),
    pub pet_conf: Value,
    pub act_conf: Value,
    pub images: BTreeMap<String, Vec<u8>>,
}

impl Theme {
    /// 某动作的图像前缀 → 对应全部帧（按序号升序）。
    fn frames_of(&self, action: &str) -> Vec<Vec<u8>> {
        let images_name = self.act_conf[action]["images"]
            .as_str()
            .or_else(|| self.pet_conf[action].as_str())
            .or_else(|| (self.act_conf.get(action).is_some()).then_some(action));
        let Some(images_name) = images_name else { return Vec::new() };
        if let Some(bare) = self.images.get(images_name) {
            return vec![bare.clone()];
        }
        let mut frames = Vec::new();
        for i in 0..9999 {
            match self.images.get(&format!("{images_name}_{i:04}")) {
                Some(bytes) => frames.push(bytes.clone()),
                None => break,
            }
        }
        frames
    }
    fn refresh_ms(&self, action: &str) -> u16 {
        let secs = self.act_conf[action]["frame_refresh"]
            .as_f64()
            .unwrap_or(0.06);
        (secs * 1000.0).round().clamp(20.0, 1000.0) as u16
    }
    fn sequence(&self, actions: &[&str]) -> (Vec<String>, Vec<Vec<u8>>, u16) {
        let mut names = Vec::new();
        let mut frames = Vec::new();
        let mut delay = 60u16;
        for action in actions {
            let part = self.frames_of(action);
            if part.is_empty() {
                continue;
            }
            if names.is_empty() {
                delay = self.refresh_ms(action);
            }
            for i in 0..part.len() {
                names.push(format!("{action}_{i:04}"));
            }
            frames.extend(part);
        }
        (names, frames, delay)
    }
}

/// 槽位表：与仓库内 `bailong` 自定义角色（`scripts/build_vpet.py`）相同，保证原宿主交互/移动/贴边协议复用。
fn slots() -> Vec<(&'static str, &'static str, &'static str, Vec<&'static str>)> {
    vec![
        ("idle", "Default", "Single", vec!["default"]),
        ("startup", "StartUP", "Single", vec!["default"]),
        ("head", "Touch_Head", "A_Start", vec!["default"]),
        ("head", "Touch_Head", "B_Loop", vec!["patpat", "default"]),
        ("head", "Touch_Head", "C_End", vec!["default"]),
        ("body", "Touch_Body", "A_Start", vec!["default"]),
        ("body", "Touch_Body", "B_Loop", vec!["disturbed", "patpat", "default"]),
        ("body", "Touch_Body", "C_End", vec!["default"]),
        ("drag", "Raised_Static", "A_Start", vec!["drag", "default"]),
        ("drag", "Raised_Static", "B_Loop", vec!["drag", "default"]),
        ("drag", "Raised_Static", "C_End", vec!["fall", "default"]),
        ("say", "Say", "A_Start", vec!["default"]),
        ("say", "Say", "B_Loop", vec!["default"]),
        ("say", "Say", "C_End", vec!["default"]),
        ("move.left", "Move", "A_Start", vec!["defaultToleft", "default"]),
        ("move.left", "Move", "B_Loop", vec!["walkleft", "default"]),
        ("move.left", "Move", "C_End", vec!["leftTodefault", "default"]),
        ("move.right", "Move", "A_Start", vec!["defaultToright", "default"]),
        ("move.right", "Move", "B_Loop", vec!["walkright", "default"]),
        ("move.right", "Move", "C_End", vec!["rightTodefault", "default"]),
        ("side.left", "SideHide_Left_Main", "A_Start", vec!["default"]),
        ("side.left", "SideHide_Left_Main", "B_Loop", vec!["lookleft", "default"]),
        ("side.left", "SideHide_Left_Main", "C_End", vec!["default"]),
        ("side.right", "SideHide_Right_Main", "A_Start", vec!["default"]),
        ("side.right", "SideHide_Right_Main", "B_Loop", vec!["lookright", "default"]),
        ("side.right", "SideHide_Right_Main", "C_End", vec!["default"]),
        ("rise.left", "SideHide_Left_Rise", "A_Start", vec!["default"]),
        ("rise.left", "SideHide_Left_Rise", "B_Loop", vec!["default"]),
        ("rise.left", "SideHide_Left_Rise", "C_End", vec!["default"]),
        ("rise.right", "SideHide_Right_Rise", "A_Start", vec!["default"]),
        ("rise.right", "SideHide_Right_Rise", "B_Loop", vec!["default"]),
        ("rise.right", "SideHide_Right_Rise", "C_End", vec!["default"]),
    ]
}

fn compose_frame(png: &[u8], canvas: (u32, u32)) -> Result<Vec<u8>, String> {
    let img = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .map_err(|_| "桌宠动画帧 PNG 无法解码".to_string())?
        .to_rgba8();
    // DyberPet 逐帧精灵是按内容裁切的、尺寸不一：统一放在逻辑画布「底部居中」（脚底基线一致）。
    let mut canvas_img = RgbaImage::new(canvas.0, canvas.1);
    let x = (canvas.0 as i64 - img.width() as i64) / 2;
    let y = canvas.1 as i64 - img.height() as i64;
    image::imageops::overlay(&mut canvas_img, &img, x, y);
    let resized = image::imageops::resize(
        &canvas_img,
        TARGET_SIZE,
        TARGET_SIZE,
        image::imageops::FilterType::Lanczos3,
    );
    let mut out = Vec::new();
    PngEncoder::new(&mut out)
        .write_image(resized.as_raw(), resized.width(), resized.height(), ExtendedColorType::Rgba8)
        .map_err(|_| "桌宠动画帧重编码失败".to_string())?;
    Ok(out)
}

/// 读取主题（`pet_conf.json` / `act_conf.json` / `action/*.dyberpet` / `info/info.json`）。
pub fn load_theme(root: &Path) -> Result<Theme, String> {
    let read_json = |rel: &str| -> Result<Value, String> {
        let text = fs::read_to_string(root.join(rel)).map_err(|_| format!("主题缺少 {rel}"))?;
        serde_json::from_str(&text).map_err(|_| format!("主题 {rel} 不是有效 JSON"))
    };
    let pet_conf = read_json("pet_conf.json")?;
    let act_conf = read_json("act_conf.json")?;
    let action_dir = root.join("action");
    let action_file = fs::read_dir(&action_dir)
        .map_err(|_| "主题缺少 action 目录".to_string())?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x == "dyberpet"))
        .ok_or("主题缺少 action/action.dyberpet")?;
    let bytes = fs::read(&action_file).map_err(|_| "无法读取桌宠动作文件")?;
    let images = parse_pickle_images(&bytes)?;
    let name = fs::read_to_string(root.join("info/info.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["petName"].as_str().map(String::from))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "自定义桌宠".into());
    let width = pet_conf["width"].as_u64().unwrap_or(400).clamp(64, 1024) as u32;
    let height = pet_conf["height"].as_u64().unwrap_or(400).clamp(64, 1024) as u32;
    Ok(Theme {
        name: name.chars().take(40).collect(),
        canvas: (width, height),
        pet_conf,
        act_conf,
        images,
    })
}

/// 把主题写到 `stage`（角色目录布局：`<stage>/custom.lps` 或调用方指定 role 根）。
pub fn write_role(theme: &Theme, stage: &Path, role: &str) -> Result<(usize, usize, u64), String> {
    let role_dir = stage.join(role);
    let anim_dir = role_dir.join("anim");
    fs::create_dir_all(&anim_dir).map_err(|_| "无法创建桌宠输出目录")?;
    let mut lines = Vec::new();
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    let mut total_frames = 0usize;
    let mut bytes = 0u64;
    for (slot, graph, part, actions) in slots() {
        let (names, frames, delay) = theme.sequence(&actions);
        if frames.is_empty() {
            return Err("桌宠主题缺少 default 动作帧".into());
        }
        let seq_key = names.join("+");
        let rel_file = if let Some(existing) = files.get(&seq_key) {
            existing.clone()
        } else {
            // 逐帧先解码到统一画布并缩放，再组装 APNG。
            let prepared = frames
                .iter()
                .map(|png| compose_frame(png, theme.canvas))
                .collect::<Result<Vec<_>, _>>()?;
            let apng = assemble_apng(&prepared, delay)?;
            total_frames += prepared.len();
            let file_name = format!("a{:03}.png", files.len());
            let path = anim_dir.join(&file_name);
            fs::write(&path, &apng).map_err(|_| "无法写入桌宠动画")?;
            bytes += apng.len() as u64;
            let rel = format!("anim/{file_name}");
            files.insert(seq_key, rel.clone());
            rel
        };
        // LinePutScript 用正斜杠转义，资源子目录使用 Windows 反斜杠。
        let path = rel_file.replace('/', "\\");
        lines.push(format!(
            "apnganimation#{role}.{slot}:|path#{path}:|graph#{graph}:|animat#{part}:|"
        ));
    }
    fs::write(role_dir.join("info.lps"), lines.join("\n")).map_err(|_| "无法写入桌宠动画清单")?;
    let header = format!(
        "pet#{role}:|intor#{}:|path#{role}:|petname#{}:|\ntouchhead:|px#100:|py#30:|sw#300:|sh#200:|\ntouchbody:|px#90:|py#230:|sw#320:|sh#250:|\nraisepoint:|happy_x#250:|happy_y#100:|nomal_x#250:|nomal_y#100:|poorcondition_x#250:|poorcondition_y#100:|ill_x#250:|ill_y#100:|\n",
        theme.name.replace([':', '|', '#'], " "),
        theme.name.replace([':', '|', '#'], " ")
    );
    fs::write(stage.join(format!("{role}.lps")), header).map_err(|_| "无法写入角色清单")?;
    fs::write(
        role_dir.join("theme.json"),
        serde_json::json!({
            "format": "dyberpet",
            "name": theme.name,
            "canvas": [theme.canvas.0, theme.canvas.1],
            "target": TARGET_SIZE,
            "animations": lines.len(),
            "frames": total_frames,
        })
        .to_string(),
    )
    .map_err(|_| "无法写入主题信息")?;
    Ok((lines.len(), total_frames, bytes))
}

// ───────────────────────────── 素材解包与安装 ─────────────────────────────

pub(crate) fn safe_extract_zip(archive: &Path, dest: &Path) -> Result<(), String> {
    let file = fs::File::open(archive).map_err(|_| "无法打开桌宠素材压缩包")?;
    let mut zip = zip::ZipArchive::new(file).map_err(|_| "无效的桌宠素材压缩包（需要 zip）")?;
    if zip.len() > 20000 {
        return Err("压缩包文件数量超限".into());
    }
    let mut bytes = 0u64;
    for index in 0..zip.len() {
        let mut item = zip.by_index(index).map_err(|_| "压缩包文件损坏")?;
        let name = item.enclosed_name().ok_or("压缩包文件路径错误")?.to_path_buf();
        if item.is_symlink()
            || item.name().map_err(|_| "压缩包文件路径错误")?.contains(':')
            || name.components().any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return Err("不支持的压缩包文件路径".into());
        }
        if item.is_dir() {
            continue;
        }
        bytes = bytes.saturating_add(item.size());
        if bytes > 1280 * 1024 * 1024 {
            return Err("压缩包解压大小超限".into());
        }
        let path = dest.join(&name);
        fs::create_dir_all(path.parent().unwrap()).map_err(|_| "无法创建解压目录")?;
        let mut out = fs::File::create(&path).map_err(|_| "无法写入解压文件")?;
        std::io::copy(&mut item, &mut out).map_err(|_| "解压失败")?;
    }
    Ok(())
}

pub(crate) fn locate_theme(root: &Path) -> Option<PathBuf> {
    if root.join("pet_conf.json").is_file() && root.join("act_conf.json").is_file() {
        return Some(root.to_path_buf());
    }
    let mut dirs: Vec<PathBuf> = fs::read_dir(root)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for dir in dirs {
        if dir.join("pet_conf.json").is_file() && dir.join("act_conf.json").is_file() {
            return Some(dir);
        }
    }
    None
}

/// 把转换结果写入主程序数据目录的桌宠扩展资源目录（`resources/pet/custom.lps` + `resources/pet/custom/`）。
pub fn install(source: &Path, data_dir: &Path) -> Result<Imported, String> {
    let host = crate::pet::payload_dir(data_dir);
    if !crate::pet::host_installed(data_dir) {
        return Err("请先导入桌宠扩展包（WPF 宿主），再导入角色素材".into());
    }
    let parent = host.parent().ok_or("桌宠目录异常")?;
    let tmp = tempfile::tempdir_in(parent).map_err(|_| "无法创建临时目录")?;
    let input = tmp.path().join("input");
    if source.is_dir() {
        // 目录：直接定位主题根，不再复制整棵目录（120MB+）。
    } else if source.is_file() {
        if source.extension().is_some_and(|x| x.eq_ignore_ascii_case("dyberpet")) {
            // 单个 action.dyberpet 不足以构成主题
            return Err("请选择包含 pet_conf.json 的 dyberpet 主题 zip 或目录".into());
        }
        fs::create_dir_all(&input).map_err(|_| "无法创建临时目录")?;
        safe_extract_zip(source, &input)?;
    } else {
        return Err("桌宠素材路径不存在".into());
    }
    let theme_root = if source.is_dir() {
        locate_theme(source).ok_or("所选目录不是 DyberPet 主题（缺少 pet_conf.json / act_conf.json）")?
    } else {
        locate_theme(&input).ok_or("压缩包内未找到 DyberPet 主题（缺少 pet_conf.json / act_conf.json）")?
    };
    let theme = load_theme(&theme_root)?;
    let stage = tmp.path().join("stage");
    let (animations, frames, bytes) = write_role(&theme, &stage, "custom")?;

    let resources = host.join("resources").join("pet");
    fs::create_dir_all(&resources).map_err(|_| "无法创建桌宠资源目录")?;
    let target_dir = resources.join("custom");
    let backup_dir = resources.join("custom.previous");
    let target_lps = resources.join("custom.lps");
    if backup_dir.exists() {
        fs::remove_dir_all(&backup_dir).map_err(|_| "上次桌宠导入未完成，请重启")?;
    }
    if target_dir.exists() {
        fs::rename(&target_dir, &backup_dir).map_err(|_| "旧角色文件被占用，请稍后重试")?;
    }
    if fs::rename(stage.join("custom"), &target_dir).is_err() {
        if backup_dir.exists() {
            let _ = fs::rename(&backup_dir, &target_dir);
        }
        return Err("安装自定义桌宠角色失败".into());
    }
    if let Err(_) = fs::copy(stage.join("custom.lps"), &target_lps) {
        let _ = fs::remove_dir_all(&target_dir);
        if backup_dir.exists() {
            let _ = fs::rename(&backup_dir, &target_dir);
        }
        return Err("安装自定义桌宠角色失败".into());
    }
    if backup_dir.exists() {
        let _ = fs::remove_dir_all(&backup_dir);
    }
    Ok(Imported {
        role: "custom".into(),
        name: theme.name,
        animations,
        frames,
        bytes,
    })
}

/// 前端命令：导入 DyberPet 主题素材（zip 或目录），转换为本工具桌宠扩展的 `custom` 角色。
#[tauri::command]
pub async fn import_dyberpet_pet(store: State<'_, Shared>, path: String) -> Result<Imported, String> {
    let dir = store.dir.clone();
    tauri::async_runtime::spawn_blocking(move || install(Path::new(&path), &dir))
        .await
        .map_err(|_| "桌宠导入失败".to_string())?
}

/// 读取当前已导入的自定义桌宠名称（未导入返回空串）。
pub fn custom_theme_name(data_dir: &Path) -> String {
    crate::providers::read(
        crate::pet::payload_dir(data_dir)
            .join("resources/pet/custom/theme.json"),
        65536,
    )
    .ok()
    .and_then(|v| v["name"].as_str().map(String::from))
    .unwrap_or_default()
}

/// 测试辅助：读取 zip 内主题并转换到指定 stage 目录。
#[cfg(test)]
fn convert_dir_to_stage(source: &Path, stage: &Path) -> Result<(Theme, usize, usize, u64), String> {
    let theme = load_theme(source)?;
    let (a, f, b) = write_role(&theme, stage, "custom")?;
    Ok((theme, a, f, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let mut img = RgbaImage::new(w, h);
        for p in img.pixels_mut() {
            *p = image::Rgba(rgba);
        }
        let mut out = Vec::new();
        PngEncoder::new(&mut out)
            .write_image(img.as_raw(), w, h, ExtendedColorType::Rgba8)
            .unwrap();
        out
    }

    fn pickle(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = vec![0x80, 0x05];
        out.push(0x95);
        out.extend(80u64.to_le_bytes());
        out.push(0x7d); // EMPTY_DICT
        out.push(0x94); // MEMOIZE
        out.push(0x28); // MARK
        for (key, value) in entries {
            out.push(0x8c);
            out.push(key.len() as u8);
            out.extend(key.as_bytes());
            out.push(0x42);
            out.extend((value.len() as u32).to_le_bytes());
            out.extend(*value);
            out.push(0x94);
        }
        out.push(0x75); // SETITEMS
        out.push(0x2e); // STOP
        out
    }

    #[test]
    fn pickle_subset_parses_frames_and_rejects_executable_opcodes() {
        let parsed = parse_pickle_images(&pickle(&[("default_0000", b"abc"), ("default_0001", b"defg")])).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed["default_0000"], b"abc");
        assert_eq!(parsed["default_0001"], b"defg");
        // GLOBAL(0x63 REDUCE / 0x93 STACK_GLOBAL) 等会被拒绝，确保绝不执行 pickle。
        assert!(parse_pickle_images(b"\x80\x05\x93\x2e").is_err());
        assert!(parse_pickle_images(b"\x80\x05\x63os\nsystem\n\x2e").is_err());
        assert!(parse_pickle_images(b"").is_err());
    }

    #[test]
    fn apng_assembly_produces_valid_structure() {
        let f0 = tiny_png(4, 4, [255, 0, 0, 255]);
        let f1 = tiny_png(4, 4, [0, 255, 0, 255]);
        let apng = assemble_apng(&[f0, f1], 60).unwrap();
        let text = String::from_utf8_lossy(&apng);
        assert!(text.contains("acTL") && text.contains("fcTL") && text.contains("fdAT"));
        assert!(apng.starts_with(b"\x89PNG\r\n\x1a\n"));
        // acTL: num_frames = 2, num_plays = 0
        let idx = apng.windows(4).position(|w| w == b"acTL").unwrap();
        assert_eq!(u32::from_be_bytes(apng[idx + 4..idx + 8].try_into().unwrap()), 2);
        assert_eq!(u32::from_be_bytes(apng[idx + 8..idx + 12].try_into().unwrap()), 0);
        // 2 个 fcTL，1 个 fdAT
        assert_eq!(apng.windows(4).filter(|w| *w == b"fcTL").count(), 2);
        assert_eq!(apng.windows(4).filter(|w| *w == b"fdAT").count(), 1);
        // 尺寸不一致的帧被拒绝
        assert!(assemble_apng(&[tiny_png(4, 4, [0; 4]), tiny_png(3, 4, [0; 4])], 60).is_err());
    }

    #[test]
    fn theme_conversion_writes_slots_and_reuses_identical_sequences() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("theme");
        fs::create_dir_all(src.join("action")).unwrap();
        fs::create_dir_all(src.join("info")).unwrap();
        fs::write(src.join("pet_conf.json"), r#"{"width":400,"height":400,"default":"default","patpat":"patpat","drag":"drag","fall":"fall"}"#).unwrap();
        fs::write(src.join("act_conf.json"), r#"{"default":{"images":"default","act_num":1,"frame_refresh":0.06},"patpat":{"images":"patpat","act_num":1,"frame_refresh":0.08},"walkleft":{"images":"walkleft","act_num":1,"frame_refresh":0.06}}"#).unwrap();
        fs::write(src.join("info/info.json"), r#"{"petName":"咕咕嘎嘎"}"#).unwrap();
        let d0 = tiny_png(40, 60, [10, 20, 30, 255]);
        let d1 = tiny_png(44, 60, [40, 50, 60, 255]);
        let p0 = tiny_png(50, 70, [70, 80, 90, 255]);
        fs::write(src.join("action/action.dyberpet"), pickle(&[("default_0000", &d0), ("default_0001", &d1), ("patpat_0000", &p0)])).unwrap();
        let stage = dir.path().join("stage");
        let (theme, animations, frames, _bytes) = convert_dir_to_stage(&src, &stage).unwrap();
        assert_eq!(theme.name, "咕咕嘎嘎");
        assert_eq!(animations, 32);
        // 使用的动作：default 2 帧 + patpat 1 帧；walkleft 缺失回退 default。
        assert_eq!(frames, 5); // 首次写出：default(2) + patpat(1) + walkleft 回退 default(2)
        let info = fs::read_to_string(stage.join("custom/info.lps")).unwrap();
        assert!(info.contains("apnganimation#custom.idle:|path#anim\\a000.png:|graph#Default:|animat#Single:|"));
        assert!(info.contains("graph#Touch_Head:|animat#B_Loop:"));
        assert!(info.contains("graph#Move:|animat#B_Loop:"));
        let lps = fs::read_to_string(stage.join("custom.lps")).unwrap();
        assert!(lps.contains("pet#custom:|") && lps.contains("petname#咕咕嘎嘎:|"));
        // 相同序列复用同一个 APNG 文件（idle 与 startup 等）
        let files: Vec<_> = fs::read_dir(stage.join("custom/anim")).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(files.len(), 2);
        let apng = fs::read(stage.join("custom/anim/a000.png")).unwrap();
        assert!(String::from_utf8_lossy(&apng).contains("acTL"));
        // 主题移到 zip 也能识别
        let root = locate_theme(&src).unwrap();
        assert_eq!(root.file_name().unwrap(), "theme");
    }

    #[test]
    #[ignore = "读取用户上传的真实 DyberPet 素材（120MB+），仅作实机转换冒烟"]
    fn real_dyberpet_theme_conversion_smoke() {
        let source = Path::new(r"D:\BaiduNetdiskDownload\咕咕嘎嘎");
        if !source.is_dir() {
            eprintln!("SKIP_REAL_DYBERPET: 素材目录不存在");
            return;
        }
        // 若指定 QUOTA_SMOKE_DATA_DIR（已放置 extensions/vpet 宿主），走完整 install 流程，供后续真机启动宿主验证。
        if let Ok(data) = std::env::var("QUOTA_SMOKE_DATA_DIR") {
            let r = install(source, Path::new(&data)).unwrap();
            eprintln!("REAL_DYBERPET_INSTALL role={} name={} animations={} frames={} bytes={}", r.role, r.name, r.animations, r.frames, r.bytes);
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let stage = dir.path().join("stage");
        let (theme, animations, frames, bytes) = convert_dir_to_stage(source, &stage).unwrap();
        eprintln!("REAL_DYBERPET name={} canvas={:?} animations={animations} frames={frames} bytes={bytes}", theme.name, theme.canvas);
        // 可选：把首帧与 info.lps 复制到 QUOTA_PREVIEW_DIR 供人工核对底部居中与槽位。
        if let Ok(out) = std::env::var("QUOTA_PREVIEW_DIR") {
            let out = Path::new(&out);
            let _ = fs::create_dir_all(out);
            let _ = fs::copy(stage.join("custom/anim/a000.png"), out.join("preview-idle.png"));
            let _ = fs::copy(stage.join("custom/anim/a001.png"), out.join("preview-patpat.png"));
            let _ = fs::copy(stage.join("custom/anim/a002.png"), out.join("preview-drag.png"));
            let _ = fs::copy(stage.join("custom/info.lps"), out.join("info.lps"));
            eprintln!("REAL_DYBERPET_PREVIEW={}", out.display());
        }
        assert!(animations > 0 && frames > 100 && bytes > 1_000_000);
    }
}