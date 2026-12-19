#requires -Version 7
# 本地构建 Quota 独立 WPF 桌宠扩展包（离线、不依赖 GitHub Releases）。
# 产物：build\pet-host\Quota-Pet-Host-win-x64.zip，可在「扩展 → 桌宠 → 导入桌宠扩展包（zip）」中导入。
# 注意：宿主可执行文件名 TokenMeter.Pet.exe 属于扩展清单协议的一部分，保持不变。
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$out = Join-Path $root 'build\pet-host'
$stage = Join-Path $out 'Quota-Pet-Host'
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Force $stage | Out-Null

dotnet build (Join-Path $root 'pet_host\TokenMeter.Pet.csproj') -c Release -o $stage --nologo | Out-Host
if ($LASTEXITCODE -ne 0) { throw '宿主编译失败' }
# 0.3.2 / protocol 1 / min_app_version 1.17.0；当前主程序 2.0.3 满足。
Copy-Item (Join-Path $root 'pet_host\extension.json') $stage -Force
New-Item -ItemType Directory -Force (Join-Path $stage 'resources\pet') | Out-Null
Get-ChildItem $stage -Filter *.pdb | Remove-Item -Force
Get-ChildItem $stage -Filter VPet-Simulator.Core.xml | Remove-Item -Force

$zip = Join-Path $out 'Quota-Pet-Host-win-x64.zip'
if (Test-Path $zip) { Remove-Item $zip -Force }
Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip -CompressionLevel Optimal
Write-Output "HOST_ZIP=$zip"
Get-Item $zip | Select-Object Name, Length | Format-Table -AutoSize