# Third-Party Notices / サードパーティ通知

kotovideo-native 本体のソースコードは [MIT License](LICENSE) です。
配布するインストーラー / バイナリには、以下のサードパーティ製ソフトウェアが含まれます。

## 同梱コンポーネント

| コンポーネント | バージョン | 同梱ファイル | ライセンス | ライセンス文 |
|---|---|---|---|---|
| FFmpeg | 9.0 (tag `n9.0`) | `avcodec-63.dll`, `avdevice-63.dll`, `avfilter-12.dll`, `avformat-63.dll`, `avutil-61.dll`, `swresample-7.dll`, `swscale-10.dll` | **GPL v2 or later** (`--enable-gpl --enable-libx264` でビルドしているため) | [licenses/FFmpeg-LICENSE.txt](licenses/FFmpeg-LICENSE.txt), [licenses/GPL-2.0.txt](licenses/GPL-2.0.txt) |
| x264 | 0.164.3108 (commit `31e19f92f00c7003fa115047ce50978bc98c3a0d`) | `libx264-164.dll` | GPL v2 or later | [licenses/GPL-2.0.txt](licenses/GPL-2.0.txt) |
| Noto Sans JP | — | 実行ファイルに埋め込み | SIL Open Font License 1.1 | [licenses/NotoSansJP-OFL-1.1.txt](licenses/NotoSansJP-OFL-1.1.txt) |

Rust クレートの依存関係は、それぞれのライセンス (主に MIT / Apache-2.0) に従います。

### FFmpeg のビルド構成

[vcpkg](https://github.com/microsoft/vcpkg) (commit `aae277acf4e7de287ddb5e208b5316614de6aad7`) で以下を実行してビルドしています。

```
vcpkg install ffmpeg[x264,ffmpeg]:x64-windows
```

主な configure オプション: `--enable-gpl --enable-libx264 --enable-shared --enable-mediafoundation --enable-d3d11va --enable-d3d12va --enable-dxva2 --enable-schannel` (`--enable-nonfree` は使用していません)。
完全な configure 行は各 DLL に埋め込まれており、`avutil` の `avutil_configuration()` で確認できます。

## 対応するソースコードの入手方法 (GPL v2 第3条)

FFmpeg と x264 の対応するソースコード (配布バイナリと同一バージョンの上流ソース、vcpkg が適用したパッチ、ビルドスクリプト) は、
バイナリを配布する各 [GitHub Release](https://github.com/koto2730/kotovideo-native/releases) に
`gpl-sources-<version>.zip` として添付します。

上流のソースは以下からも入手できます。

- FFmpeg 9.0: https://github.com/FFmpeg/FFmpeg/releases/tag/n9.0 (https://ffmpeg.org/releases/)
- x264: https://code.videolan.org/videolan/x264/-/tree/31e19f92f00c7003fa115047ce50978bc98c3a0d
- vcpkg のポート (パッチとビルド手順): https://github.com/microsoft/vcpkg/tree/aae277acf4e7de287ddb5e208b5316614de6aad7/ports/ffmpeg ,
  https://github.com/microsoft/vcpkg/tree/aae277acf4e7de287ddb5e208b5316614de6aad7/ports/x264

## 特許について

H.264 などの動画コーデックは、著作権ライセンスとは別に特許の対象となる場合があります。
本ソフトウェアのライセンスは特許ライセンスを付与するものではありません。商用利用・商用配布の際は各自で確認してください。
