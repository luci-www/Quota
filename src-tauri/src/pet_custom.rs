//! 原生自定义桌宠：把 DyberPet 主题（`pet_conf.json` / `act_conf.json` / `info/info.json` /
//! `action/action.dyberpet`）转换为 Quota 自己的帧动画资源，由内置的 `pet-{slot}` 透明窗口直接播放。
//!
//! 与旧版 `pet_import`（转 APNG 交给 WPF VPet 宿主）不同，这里不依赖任何外部宿主：
//! 1. 复用 `pet_import::load_theme` 的受限 pickle 解析，只读取常用动作（default/drag/patpat/...）；
//! 2. 每帧裁掉透明边缘、统一按内容尺寸缩放并底部居中合成到固定 160×180 画布，避免播放抖动；
//! 3. 输出到 `%APPDATA%/Quota/pets/<id>/`（`pet.json` + `frames/<action>/NNNN.png`），
//!    prefs 里以 `dyber:<id>` 作为角色标识；设置页和桌宠右键菜单都按此读取。

use crate::{
    pet,
    settings::{Shared, Store},
};
use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder, RgbaImage};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
use tauri::{AppHandle, Emitter, State};

/// 只读资源协议：`http://quota-pet.localhost/pet/<id>/<相对路径>`。
/// 不开放任意文件读取，仅允许 `pets/<id>/pet.json`、`preview.png` 与 `frames/...`。
pub fn serve_asset(
    data_dir: &Path,
    uri_path: &str,
) -> tauri::http::Response<Cow<'static, [u8]>> {
    let not_found = || {
        tauri::http::Response::builder()
            .status(404)
            .body(Cow::Borrowed(&b""[..]))
            .unwrap()
    };
    let Some(rest) = uri_path.strip_prefix("/pet/") else {
        return not_found();
    };
    let (id, rel) = rest.split_once('/').unwrap_or(("", ""));
    if !pet::valid_custom_id(id)
        || rel.is_empty()
        || rel.contains("..")
        || rel.contains('\\')
        || !(rel == "pet.json" || rel == "preview.png" || rel.starts_with("frames/"))
    {
        return not_found();
    }
    let file = pets_dir(data_dir).join(id).join(rel);
    let Ok(bytes) = fs::read(&file) else {
        return not_found();
    };
    let content_type = if rel.ends_with(".json") {
        "application/json"
    } else if rel.ends_with(".png") {
        "image/png"
    } else {
        "application/octet-stream"
    };
    tauri::http::Response::builder()
        .status(200)
        .header("Content-Type", content_type)
        .header("Access-Control-Allow-Origin", "*")
        .header("Cache-Control", "max-age=3600")
        .body(Cow::Owned(bytes))
        .unwrap_or_else(|_| not_found())
}

fn asset_url(id: &str, rel: &str) -> String {
    format!("http://quota-pet.localhost/pet/{id}/{}", rel.replace('\\', "/"))
}

const SCHEMA: u32 = 1;
/// 输出画布（逻辑像素）：与 Pet.vue 的舞台保持一致。
pub const CANVAS_W: u32 = 160;
pub const CANVAS_H: u32 = 180;
/// 单个动作最多保留的帧数；超出时按均匀间隔抽帧并等比延长帧间隔。
const MAX_FRAMES_PER_ACTION: usize = 140;
/// 只提取界面会播放的动作，既控制导入耗时与磁盘占用，也避免把 120MB 素材全部展开。
const ACTIONS: [&str; 9] = [
    "default",
    "drag",
    "patpat",
    "lookleft",
    "lookright",
    "dance",
    "nap_loop",
    "read_loop",
    "play_phone_loop",
];

#[derive(Clone, Serialize, Deserialize)]
struct StoredAction {
    frames: Vec<String>,
    interval_ms: u32,
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredPet {
    schema: u32,
    id: String,
    name: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    intro: String,
    preview: String,
    canvas_w: u32,
    canvas_h: u32,
    actions: BTreeMap<String, StoredAction>,
}

/// 设置页与桌宠菜单展示的摘要。
#[derive(Clone, Serialize)]
pub struct CustomPetSummary {
    pub id: String,
    pub role: String,
    pub name: String,
    pub author: String,
    pub intro: String,
    /// 绝对路径；前端经 `convertFileSrc` 交给 asset 协议。
    pub preview: String,
    pub frames: usize,
}

#[derive(Clone, Serialize)]
pub struct RuntimeAction {
    /// 绝对路径列表。
    pub frames: Vec<String>,
    pub interval_ms: u32,
}

/// 桌宠窗口播放所需的完整帧信息。
#[derive(Clone, Serialize)]
pub struct CustomPetRuntime {
    pub id: String,
    pub name: String,
    pub author: String,
    pub intro: String,
    pub preview: String,
    pub canvas_w: u32,
    pub canvas_h: u32,
    pub actions: BTreeMap<String, RuntimeAction>,
}

fn pets_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("pets")
}

fn summary_of(dir: &Path, meta: &StoredPet) -> CustomPetSummary {
    let preview = dir.join(&meta.preview);
    CustomPetSummary {
        id: meta.id.clone(),
        role: format!("dyber:{}", meta.id),
        name: meta.name.clone(),
        author: meta.author.clone(),
        intro: meta.intro.clone(),
        preview: if preview.is_file() {
            asset_url(&meta.id, &meta.preview)
        } else {
            String::new()
        },
        frames: meta.actions.values().map(|a| a.frames.len()).sum(),
    }
}

fn read_meta(dir: &Path, id: &str) -> Result<StoredPet, String> {
    if !pet::valid_custom_id(id) {
        return Err("桌宠标识无效".into());
    }
    let path = pets_dir(dir).join(id).join("pet.json");
    let text = fs::read_to_string(&path).map_err(|_| "桌宠不存在或已被移除".to_string())?;
    let meta: StoredPet = serde_json::from_str(&text).map_err(|_| "桌宠数据已损坏".to_string())?;
    if meta.id != id || meta.schema != SCHEMA || meta.actions.is_empty() {
        return Err("桌宠数据版本不兼容，请重新导入".into());
    }
    Ok(meta)
}

/// 扫描已安装的自定义桌宠（按名称排序）。
pub fn list_installed(data_dir: &Path) -> Vec<CustomPetSummary> {
    let root = pets_dir(data_dir);
    let Ok(entries) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut list: Vec<CustomPetSummary> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let dir = e.path();
            let id = dir.file_name()?.to_string_lossy().to_string();
            if id.starts_with('.') {
                return None;
            }
            read_meta(data_dir, &id).ok().map(|meta| summary_of(&dir, &meta))
        })
        .collect();
    list.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
    list
}

fn runtime_of(dir: &Path, meta: &StoredPet) -> Result<CustomPetRuntime, String> {
    let _ = dir;
    let mut actions = BTreeMap::new();
    for (name, action) in &meta.actions {
        let frames: Vec<String> = action
            .frames
            .iter()
            .map(|rel| asset_url(&meta.id, rel))
            .collect();
        actions.insert(
            name.clone(),
            RuntimeAction {
                frames,
                interval_ms: action.interval_ms,
            },
        );
    }
    Ok(CustomPetRuntime {
        id: meta.id.clone(),
        name: meta.name.clone(),
        author: meta.author.clone(),
        intro: meta.intro.clone(),
        preview: asset_url(&meta.id, &meta.preview),
        canvas_w: meta.canvas_w,
        canvas_h: meta.canvas_h,
        actions,
    })
}

fn load_runtime(dir: &Path, id: &str) -> Result<CustomPetRuntime, String> {
    let meta = read_meta(dir, id)?;
    runtime_of(dir, &meta)
}

/// 从受限 pickle 帧表里按 `<images>_<数字>` 收集完整动作帧（数字后缀按数值升序，兼容不补零序号）。
fn collect_frames(images: &BTreeMap<String, Vec<u8>>, prefix: &str) -> Vec<Vec<u8>> {
    let head = format!("{prefix}_");
    let mut numbered: Vec<(u64, Vec<u8>)> = images
        .iter()
        .filter_map(|(key, bytes)| {
            let digits = key.strip_prefix(&head)?;
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            Some((digits.parse::<u64>().ok()?, bytes.clone()))
        })
        .collect();
    if !numbered.is_empty() {
        numbered.sort_by_key(|(idx, _)| *idx);
        return numbered.into_iter().map(|(_, bytes)| bytes).collect();
    }
    // 少数主题把单帧存成不带序号的前缀键。
    images.get(prefix).cloned().into_iter().collect()
}

fn action_interval_ms(conf: &serde_json::Value) -> u32 {
    let secs = conf["frame_refresh"].as_f64().unwrap_or(0.06);
    (secs * 1000.0).round().clamp(30.0, 600.0) as u32
}

fn action_images_name(theme: &crate::pet_import::Theme, action: &str) -> String {
    theme.act_conf[action]["images"]
        .as_str()
        .or_else(|| theme.pet_conf[action].as_str())
        .map(String::from)
        .unwrap_or_else(|| action.to_owned())
}

/// 解析主题并写出帧资源；`raw_actions` 保存（抽帧后的）原始 PNG 字节与帧间隔。
fn extract_actions(
    theme: &crate::pet_import::Theme,
) -> BTreeMap<String, (Vec<Vec<u8>>, u32)> {
    let mut raw_actions = BTreeMap::new();
    for action in ACTIONS {
        let Some(conf) = theme.act_conf.get(action) else {
            continue;
        };
        let prefix = action_images_name(theme, action);
        let mut frames = collect_frames(&theme.images, &prefix);
        if frames.is_empty() {
            continue;
        }
        let base_ms = action_interval_ms(conf);
        let total = frames.len();
        if total > MAX_FRAMES_PER_ACTION {
            let step = total.div_ceil(MAX_FRAMES_PER_ACTION);
            let sampled: Vec<Vec<u8>> = frames.into_iter().step_by(step).collect();
            let interval = base_ms.saturating_mul(step as u32).clamp(30, 1500);
            raw_actions.insert(action.to_owned(), (sampled, interval));
        } else {
            frames.shrink_to_fit();
            raw_actions.insert(action.to_owned(), (frames, base_ms));
        }
    }
    raw_actions
}

/// 非透明像素包围盒（alpha > 8），全透明返回 None。
fn alpha_bbox(img: &RgbaImage) -> Option<(u32, u32, u32, u32)> {
    let (mut min_x, mut min_y) = (u32::MAX, u32::MAX);
    let (mut max_x, mut max_y) = (0u32, 0u32);
    let (w, h) = img.dimensions();
    for y in 0..h {
        for x in 0..w {
            if img.get_pixel(x, y)[3] > 8 {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    if min_x == u32::MAX {
        None
    } else {
        Some((min_x, min_y, max_x + 1, max_y + 1))
    }
}

struct Cropped {
    action: String,
    image: RgbaImage,
}

fn encode_png(img: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    PngEncoder::new(&mut out)
        .write_image(
            img.as_raw(),
            img.width(),
            img.height(),
            ExtendedColorType::Rgba8,
        )
        .map_err(|_| "桌宠动画帧重编码失败".to_string())?;
    Ok(out)
}

fn build_pet_id(name: &str, author: &str) -> String {
    let digest = Sha256::digest(format!("{name}|{author}").as_bytes());
    let hex: String = digest.iter().take(5).map(|b| format!("{b:02x}")).collect();
    format!("pet-{hex}")
}

fn read_info(root: &Path) -> (String, String, String) {
    let value = fs::read_to_string(root.join("info/info.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .unwrap_or_default();
    let name = value["petName"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("自定义桌宠")
        .chars()
        .take(40)
        .collect::<String>();
    let author = value["author"]
        .as_str()
        .or_else(|| value["author"]["name"].as_str())
        .unwrap_or("")
        .trim()
        .chars()
        .take(60)
        .collect::<String>();
    let intro = value["intro"]
        .as_str()
        .unwrap_or("")
        .trim()
        .chars()
        .take(200)
        .collect::<String>();
    (name, author, intro)
}

/// 把源目录/zip 解析并安装为 `<data_dir>/pets/<id>/`，返回摘要。
pub fn import_path(data_dir: &Path, source: &Path) -> Result<CustomPetSummary, String> {
    if !source.exists() {
        return Err("所选桌宠路径不存在".into());
    }
    let tmp = tempfile::tempdir().map_err(|_| "无法创建导入临时目录".to_string())?;
    let theme_root = if source.is_dir() {
        crate::pet_import::locate_theme(source)
            .ok_or("所选目录不是 DyberPet 主题（缺少 pet_conf.json / act_conf.json）")?
    } else {
        if source
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("dyberpet"))
        {
            return Err("请选择包含 pet_conf.json 的桌宠文件夹或 ZIP 压缩包".into());
        }
        let input = tmp.path().join("input");
        fs::create_dir_all(&input).map_err(|_| "无法创建解压目录")?;
        crate::pet_import::safe_extract_zip(source, &input)?;
        crate::pet_import::locate_theme(&input)
            .ok_or("压缩包内未找到 DyberPet 主题（缺少 pet_conf.json / act_conf.json）")?
    };

    let (info_name, author, intro) = read_info(&theme_root);
    let theme = crate::pet_import::load_theme(&theme_root)?;
    let name = if info_name == "自定义桌宠" && !theme.name.trim().is_empty() {
        theme.name.clone()
    } else {
        info_name
    };
    let raw_actions = extract_actions(&theme);
    drop(theme);
    if !raw_actions.contains_key("default") {
        return Err("桌宠主题缺少 default 动作帧".into());
    }

    // 第一遍解码：裁掉透明边，统计统一缩放所需的最大内容尺寸。
    let mut cropped: Vec<Cropped> = Vec::new();
    let mut max_w = 1u32;
    let mut max_h = 1u32;
    for (action, (frames, _)) in &raw_actions {
        for bytes in frames {
            let img = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
                .map_err(|_| "桌宠动画帧 PNG 无法解码".to_string())?
                .to_rgba8();
            let Some((x0, y0, x1, y1)) = alpha_bbox(&img) else {
                continue;
            };
            let crop = image::imageops::crop_imm(&img, x0, y0, x1 - x0, y1 - y0).to_image();
            max_w = max_w.max(crop.width());
            max_h = max_h.max(crop.height());
            cropped.push(Cropped {
                action: action.clone(),
                image: crop,
            });
        }
    }
    if cropped.is_empty() {
        return Err("桌宠主题没有可用的可见帧".into());
    }
    // 所有动作共用同一缩放系数，保证角色在切换动作时不忽大忽小；脚底对齐画布底部。
    let scale = (((CANVAS_W - 4) as f32) / max_w as f32)
        .min(((CANVAS_H - 4) as f32) / max_h as f32);
    let interpolate = image::imageops::FilterType::Lanczos3;

    let id = build_pet_id(&name, &author);
    let root_dir = pets_dir(data_dir);
    let parent_dir = root_dir.parent().ok_or("数据目录异常")?;
    let stage = tempfile::tempdir_in(parent_dir)
        .map_err(|_| "无法创建桌宠安装目录")?;
    // 资源最终位于 pets/<id>，先在 pets/.stage-xxx/<id> 写完后原子替换。
    let stage_id = stage.path().join(&id);
    fs::create_dir_all(stage_id.join("frames")).map_err(|_| "无法创建桌宠资源目录")?;

    let mut stored = StoredPet {
        schema: SCHEMA,
        id: id.clone(),
        name: name.clone(),
        author: author.clone(),
        intro: intro.clone(),
        preview: String::new(),
        canvas_w: CANVAS_W,
        canvas_h: CANVAS_H,
        actions: BTreeMap::new(),
    };
    let mut counters: BTreeMap<String, usize> = BTreeMap::new();
    let mut total_frames = 0usize;
    for item in cropped {
        let tw = ((item.image.width() as f32 * scale).round() as u32)
            .clamp(1, CANVAS_W);
        let th = ((item.image.height() as f32 * scale).round() as u32)
            .clamp(1, CANVAS_H);
        let resized = if tw == item.image.width() && th == item.image.height() {
            item.image
        } else {
            image::imageops::resize(&item.image, tw, th, interpolate)
        };
        let mut canvas = RgbaImage::new(CANVAS_W, CANVAS_H);
        let x = (CANVAS_W as i64 - tw as i64) / 2;
        let y = CANVAS_H as i64 - th as i64;
        image::imageops::overlay(&mut canvas, &resized, x, y);
        let encoded = encode_png(&canvas)?;
        let index = counters.entry(item.action.clone()).or_insert(0);
        let rel = format!("frames/{}/{:04}.png", item.action, *index);
        *index += 1;
        let target = stage_id.join(&rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|_| "无法创建桌宠帧目录")?;
        }
        fs::write(&target, encoded).map_err(|_| "无法写入桌宠动画帧")?;
        total_frames += 1;
        let interval_ms = raw_actions
            .get(&item.action)
            .map(|(_, ms)| *ms)
            .unwrap_or(60);
        let entry = stored.actions.entry(item.action).or_insert_with(|| StoredAction {
            frames: Vec::new(),
            interval_ms,
        });
        entry.frames.push(rel);
    }
    let preview = stored
        .actions
        .get("default")
        .and_then(|a| a.frames.first())
        .cloned()
        .or_else(|| stored.actions.values().find_map(|a| a.frames.first().cloned()))
        .ok_or("桌宠主题缺少 default 动作帧")?;
    stored.preview = preview;
    // 校验动作帧数量与元数据一致，防止写盘中断留下半残目录（临时目录整体会被清理）。
    let written: usize = stored.actions.values().map(|a| a.frames.len()).sum();
    if written != total_frames {
        return Err("桌宠帧写入不完整".into());
    }
    fs::write(
        stage_id.join("pet.json"),
        serde_json::to_vec_pretty(&stored).map_err(|_| "桌宠元数据序列化失败")?,
    )
    .map_err(|_| "无法写入桌宠元数据")?;

    let root = &root_dir;
    fs::create_dir_all(root).map_err(|_| "无法创建桌宠目录")?;
    let target = root.join(&id);
    let backup = root.join(format!(".{id}.previous"));
    if backup.exists() {
        let _ = fs::remove_dir_all(&backup);
    }
    if target.exists() {
        fs::rename(&target, &backup).map_err(|_| "旧桌宠文件被占用，请稍后重试")?;
    }
    if fs::rename(&stage_id, &target).is_err() {
        if backup.exists() {
            let _ = fs::rename(&backup, &target);
        }
        return Err("安装自定义桌宠失败".into());
    }
    if backup.exists() {
        let _ = fs::remove_dir_all(&backup);
    }
    Ok(summary_of(&target, &stored))
}

/// 移除已导入的自定义桌宠，同时把它从 prefs.pets 中清掉。
pub fn remove_installed(app: &AppHandle, store: &Store, id: &str) -> Result<(), String> {
    if !pet::valid_custom_id(id) {
        return Err("桌宠标识无效".into());
    }
    let target = pets_dir(&store.dir).join(id);
    if !target.is_dir() {
        return Err("桌宠不存在".into());
    }
    fs::remove_dir_all(&target).map_err(|_| "桌宠文件被占用，无法移除".to_string())?;
    let role = format!("dyber:{id}");
    store.update(app, |config| {
        config.prefs.pets.retain(|r| r != &role);
        Ok(())
    })?;
    let list = list_installed(&store.dir);
    for label in pet::targets(app) {
        let _ = app.emit_to(&label, "custom_pets", &list);
    }
    Ok(())
}

// ───────────────────────────── Tauri 命令 ─────────────────────────────

#[tauri::command]
pub fn custom_pets(store: State<Shared>) -> Vec<CustomPetSummary> {
    list_installed(&store.dir)
}

#[tauri::command]
pub fn custom_pet(store: State<Shared>, id: String) -> Result<CustomPetRuntime, String> {
    load_runtime(&store.dir, &id)
}

#[tauri::command]
pub async fn import_custom_pet(
    app: AppHandle,
    store: State<'_, Shared>,
    path: String,
) -> Result<CustomPetSummary, String> {
    let dir = store.dir.clone();
    let source = PathBuf::from(path);
    let summary = tauri::async_runtime::spawn_blocking(move || import_path(&dir, &source))
        .await
        .map_err(|_| "桌宠导入任务失败".to_string())??;
    let list = list_installed(&store.dir);
    for label in pet::targets(&app) {
        let _ = app.emit_to(&label, "custom_pets", &list);
    }
    Ok(summary)
}

#[tauri::command]
pub async fn remove_custom_pet(
    app: AppHandle,
    store: State<'_, Shared>,
    id: String,
) -> Result<(), String> {
    let (store_inner, package) = (store.inner().clone(), id);
    tauri::async_runtime::spawn_blocking(move || remove_installed(&app, &store_inner, &package))
        .await
        .map_err(|_| "桌宠移除任务失败".to_string())?
}

/// CLI：`Quota.exe --import-pet <目录|zip> [--enable]`，导入后打印摘要；`--enable` 会写入 pets 列表。
pub fn cli_import(path: &Path, enable: bool) -> Result<String, String> {
    let store = Store::open()?;
    let summary = import_path(&store.dir, path)?;
    if enable {
        store.enable_pet_role(&summary.role)?;
    }
    Ok(format!(
        "IMPORTED role={} name={} author={} frames={} preview={}",
        summary.role, summary.name, summary.author, summary.frames, summary.preview
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;
    use std::io::Write;

    fn tiny_png(w: u32, h: u32, rect: (u32, u32, u32, u32)) -> Vec<u8> {
        let mut img = RgbaImage::new(w, h);
        for y in rect.1..rect.3 {
            for x in rect.0..rect.2 {
                img.put_pixel(x, y, Rgba([30, 60, 90, 255]));
            }
        }
        encode_png(&img).unwrap()
    }

    fn pickle(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = vec![0x80, 0x05, 0x95, 0, 0, 0, 0, 0, 0, 0, 0, 0x7d, 0x94, 0x28];
        for (key, value) in entries {
            out.push(0x8c);
            out.push(key.len() as u8);
            out.extend(key.as_bytes());
            out.push(0x42);
            out.extend((value.len() as u32).to_le_bytes());
            out.extend(*value);
            out.push(0x94);
        }
        out.push(0x75);
        out.push(0x2e);
        out
    }

    fn write_theme(root: &Path) {
        fs::create_dir_all(root.join("action")).unwrap();
        fs::create_dir_all(root.join("info")).unwrap();
        fs::write(
            root.join("pet_conf.json"),
            r#"{"width":200,"height":200,"default":"default"}"#,
        )
        .unwrap();
        fs::write(
            root.join("act_conf.json"),
            r#"{"default":{"images":"default","act_num":1,"frame_refresh":0.06},"patpat":{"images":"patpat","act_num":1,"frame_refresh":0.08}}"#,
        )
        .unwrap();
        fs::write(
            root.join("info/info.json"),
            r#"{"petName":"测试桌宠","author":{"name":"作者甲"},"intro":"用于单元测试"}"#,
        )
        .unwrap();
        let d0 = tiny_png(80, 120, (20, 10, 60, 115));
        let d1 = tiny_png(90, 130, (10, 20, 80, 125));
        let p0 = tiny_png(80, 120, (30, 30, 50, 118));
        fs::write(
            root.join("action/action.dyberpet"),
            pickle(&[
                ("default_0000", &d0),
                ("default_0001", &d1),
                ("patpat_0000", &p0),
            ]),
        )
        .unwrap();
    }

    #[test]
    fn collect_frames_sorts_numeric_suffixes_including_unpadded() {
        let mut images = BTreeMap::new();
        for key in ["walk_10", "walk_2", "walk_0"] {
            images.insert(key.into(), vec![1]);
        }
        images.insert("other_0".into(), vec![9]);
        assert_eq!(collect_frames(&images, "walk"), vec![vec![1], vec![1], vec![1]]);
        // 验证按数值排序：0 → 2 → 10（内容相同，改用不同内容区分顺序）。
        images.insert("walk_0".into(), vec![0]);
        images.insert("walk_2".into(), vec![2]);
        images.insert("walk_10".into(), vec![10]);
        assert_eq!(collect_frames(&images, "walk"), vec![vec![0], vec![2], vec![10]]);
    }

    #[test]
    fn import_path_normalizes_frames_and_lists_installed_pet() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("theme/咕咕");
        write_theme(&src);
        let data = tmp.path().join("data");
        fs::create_dir_all(&data).unwrap();
        let summary = import_path(&data, &tmp.path().join("theme")).unwrap();
        assert_eq!(summary.name, "测试桌宠");
        assert_eq!(summary.author, "作者甲");
        assert_eq!(summary.role, format!("dyber:{}", summary.id));
        assert_eq!(summary.frames, 3);
        assert!(summary.preview.starts_with("http://quota-pet.localhost/pet/"));
        let preview_file = pets_dir(&data)
            .join(&summary.id)
            .join("frames/default/0000.png");
        assert!(preview_file.is_file());
        // 归一化后的帧尺寸为统一固定画布。
        let preview = image::open(&preview_file).unwrap();
        assert_eq!((preview.width(), preview.height()), (CANVAS_W, CANVAS_H));
        // 第二帧（更宽更高的内容）同样输出固定画布。
        let frame1 = pets_dir(&data)
            .join(&summary.id)
            .join("frames/default/0001.png");
        let img1 = image::open(frame1).unwrap();
        assert_eq!((img1.width(), img1.height()), (CANVAS_W, CANVAS_H));

        let list = list_installed(&data);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, summary.id);
        let runtime = load_runtime(&data, &summary.id).unwrap();
        assert_eq!(runtime.canvas_w, CANVAS_W);
        assert_eq!(runtime.actions["default"].frames.len(), 2);
        assert_eq!(runtime.actions["patpat"].frames.len(), 1);
        assert!(runtime.actions["default"].frames.iter().all(|p| p.starts_with("http://quota-pet.localhost/pet/")));
        assert!(runtime.actions["default"].interval_ms >= 30);
        assert!(!runtime.actions.contains_key("dance"));
        // 协议只允许读取桌宠目录内的资源。
        let ok = serve_asset(&data, &format!("/pet/{}/frames/default/0000.png", summary.id));
        assert_eq!(ok.status(), 200);
        assert_eq!(ok.headers()["Content-Type"], "image/png");
        assert_eq!(serve_asset(&data, &format!("/pet/{}/../quota.json", summary.id)).status(), 404);
        assert_eq!(serve_asset(&data, "/pet/../quota.json").status(), 404);
        assert_eq!(serve_asset(&data, "/other").status(), 404);

        // 再次导入同一主题会原子覆盖而不是叠加。
        let again = import_path(&data, &src).unwrap();
        assert_eq!(again.id, summary.id);
        assert_eq!(list_installed(&data).len(), 1);

        // zip 导入路径同样可用。
        let zip_path = tmp.path().join("pet.zip");
        {
            let mut zip = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
            let walk = walkdir::WalkDir::new(&src);
            for entry in walk.into_iter().filter_map(|e| e.ok()) {
                if entry.file_type().is_file() {
                    let rel = entry.path().strip_prefix(&src).unwrap().to_string_lossy();
                    zip.start_file(format!("测试桌宠/{rel}"), zip::write::SimpleFileOptions::default())
                        .unwrap();
                    zip.write_all(&fs::read(entry.path()).unwrap()).unwrap();
                }
            }
            zip.finish().unwrap();
        }
        let from_zip = import_path(&data, &zip_path).unwrap();
        assert_eq!(from_zip.id, summary.id);
        assert!(matches!(
            import_path(&data, &tmp.path().join("missing")),
            Err(_)
        ));
    }
}