# kotovideo-native

Rust + [egui](https://github.com/emilk/egui) + FFmpeg (`ffmpeg-next`) で作ったデスクトップ動画編集ツールです。
外部の ffmpeg プロセスを使わず、libav* を直接呼び出してデコード・フィルタ・エンコードを行います。

## 主な機能

- 動画のプレビュー再生・スクラブ (音声再生・音量調整対応)
- 範囲指定のぼかし / モザイク (トラッキング対応、ライブ近似プレビュー + 正確なプレビュー生成)
- トリム・書き出し (音声トラック対応、元動画の音量調整)
- 複数クリップのシーケンス書き出し (クロスフェード対応)
- 日本語 UI (Noto Sans JP 同梱)

## ビルド

Rust (edition 2024 対応版) が必要です。

### Windows (MSVC)

1. [vcpkg](https://github.com/microsoft/vcpkg) で FFmpeg をインストールします。

   ```powershell
   vcpkg install ffmpeg[x264,ffmpeg]:x64-windows
   ```

2. bindgen 用に LLVM (libclang) をインストールします。
3. `.cargo/config.toml.example` を `.cargo/config.toml` にコピーし、`VCPKG_ROOT` / `LIBCLANG_PATH` などを自分の環境に合わせて書き換えます。
4. ビルド・実行します。

   ```powershell
   cargo run --release
   ```

   ビルド時に `build.rs` が vcpkg の FFmpeg DLL を `target/<profile>/` と `ffmpeg_dlls/` にコピーします。

### Linux / macOS

pkg-config から見える FFmpeg 開発パッケージ (Homebrew の `ffmpeg`、Debian/Ubuntu の `libav*-dev` など) と libclang を入れたうえで `cargo run --release` してください。

## ライセンス

このプロジェクトのソースコードは [MIT License](LICENSE) で公開しています。

### サードパーティ

- **FFmpeg / x264** — 実行時に動的リンクします。`x264` を有効にしたビルドのため、FFmpeg 全体が **GPL v2 以降** になります。リポジトリには DLL を含めていません。
- **Noto Sans JP** — SIL Open Font License 1.1
- その他の Rust クレートはそれぞれのライセンスに従います。

詳細は [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) と [licenses/](licenses/) を参照してください。

### バイナリを配布する場合

インストーラーには FFmpeg / x264 の DLL と、ライセンス文 (`LICENSE`, `THIRD_PARTY_NOTICES.md`, `licenses/`) が入ります。
GPL v2 に従い、対応するソースコードを Release に一緒に添付してください。

```powershell
./scripts/collect-gpl-sources.ps1 -Version 0.1.0   # -> dist/gpl-sources-0.1.0.zip
```
