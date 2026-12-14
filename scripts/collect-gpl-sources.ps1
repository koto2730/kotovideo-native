<#
.SYNOPSIS
  GPL v2 の義務 (対応するソースコードの提供) のため、同梱する FFmpeg / x264 のソース一式を
  zip にまとめる。できた zip はインストーラーと一緒に GitHub Release へ添付する。

.EXAMPLE
  ./scripts/collect-gpl-sources.ps1 -Version 0.1.0
  # -> dist/gpl-sources-0.1.0.zip
#>
param(
    [Parameter(Mandatory = $true)][string]$Version,
    [string]$VcpkgRoot = $env:VCPKG_ROOT
)
$ErrorActionPreference = 'Stop'

if (-not $VcpkgRoot -or -not (Test-Path $VcpkgRoot)) {
    throw "vcpkg が見つかりません。-VcpkgRoot か環境変数 VCPKG_ROOT を指定してください。"
}

$repoRoot = Split-Path -Parent $PSScriptRoot
$dist = Join-Path $repoRoot 'dist'
$work = Join-Path $dist "gpl-sources-$Version"
if (Test-Path $work) { Remove-Item -Recurse -Force $work }
New-Item -ItemType Directory -Force $work | Out-Null

# 1. 上流ソースのアーカイブ (vcpkg がビルド時にダウンロードしたもの)
$downloads = Join-Path $VcpkgRoot 'downloads'
$archives = Get-ChildItem $downloads -File | Where-Object { $_.Name -match '^(ffmpeg-ffmpeg-|videolan-x264-)' }
if (-not ($archives | Where-Object Name -like 'ffmpeg-*')) { throw "FFmpeg のソースアーカイブが $downloads にありません。" }
if (-not ($archives | Where-Object Name -like 'videolan-x264-*')) { throw "x264 のソースアーカイブが $downloads にありません。" }
$upstream = New-Item -ItemType Directory -Force (Join-Path $work 'upstream')
$archives | Copy-Item -Destination $upstream

# 2. vcpkg のポート (適用したパッチ・ビルドスクリプト)
$ports = New-Item -ItemType Directory -Force (Join-Path $work 'vcpkg-ports')
foreach ($p in 'ffmpeg', 'x264') {
    Copy-Item -Recurse (Join-Path $VcpkgRoot "ports/$p") (Join-Path $ports $p)
}

# 3. ビルド情報 (ABI 情報とインストール済みバージョン)
$info = New-Item -ItemType Directory -Force (Join-Path $work 'build-info')
foreach ($p in 'ffmpeg', 'x264') {
    Copy-Item (Join-Path $VcpkgRoot "installed/x64-windows/share/$p/vcpkg_abi_info.txt") (Join-Path $info "$p-vcpkg_abi_info.txt")
}
$vcpkgCommit = git -c "safe.directory=$VcpkgRoot" -C $VcpkgRoot rev-parse HEAD 2>$null
@"
kotovideo-native $Version に同梱した FFmpeg / x264 の対応するソースコード一式です。

- upstream/      : 上流ソースのアーカイブ (vcpkg が取得したもの)
- vcpkg-ports/   : vcpkg のポート定義 (適用パッチ・ビルド手順)
- build-info/    : vcpkg の ABI 情報 (configure オプション等を含む)

vcpkg commit: $vcpkgCommit
ビルドコマンド: vcpkg install ffmpeg[x264,ffmpeg]:x64-windows

ライセンス: GPL v2 or later (THIRD_PARTY_NOTICES.md を参照)
"@ | Set-Content -Encoding utf8 (Join-Path $work 'README.txt')
Copy-Item (Join-Path $repoRoot 'licenses/GPL-2.0.txt') $work

$zip = Join-Path $dist "gpl-sources-$Version.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path (Join-Path $work '*') -DestinationPath $zip
Remove-Item -Recurse -Force $work
Write-Host "作成しました: $zip"
