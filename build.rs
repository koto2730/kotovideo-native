use std::path::PathBuf;

fn main() {
    #[cfg(target_os = "windows")]
    {
        copy_vcpkg_dlls();
        setup_windows_icon();
    }

    println!("cargo:rerun-if-changed=build.rs");
}

#[cfg(target_os = "windows")]
fn setup_windows_icon() {
    let mut res = winres::WindowsResource::new();
    res.set_icon("assets/icon.ico");
    let _ = res.compile();
}

/// `ffmpeg-next`/`ffmpeg-sys-next`はvcpkgのFFmpeg(動的リンク)に依存しており、実行時に
/// avcodec-*.dll等が見つかる場所(exeと同じディレクトリ、またはPATH)に無いと起動できない。
/// cargoの`[env]`設定でPATHを安全に追記する標準的な方法が無いため、ビルドのたびに
/// vcpkgのbinディレクトリからexeの出力先(target/<profile>/)へ直接DLLをコピーする。
#[cfg(target_os = "windows")]
fn copy_vcpkg_dlls() {
    println!("cargo:rerun-if-env-changed=VCPKG_ROOT");
    let Ok(vcpkg_root) = std::env::var("VCPKG_ROOT") else {
        println!("cargo:warning=VCPKG_ROOTが未設定です: DLLコピーをスキップします(.cargo/config.toml.example を参照)");
        return;
    };
    let vcpkg_bin = PathBuf::from(vcpkg_root).join("installed/x64-windows/bin");

    // OUT_DIR は target/<profile>/build/<pkg>-<hash>/out なので、3階層上が target/<profile>/。
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let Some(target_profile_dir) = out_dir.ancestors().nth(3) else {
        return;
    };

    if !vcpkg_bin.is_dir() {
        println!(
            "cargo:warning=vcpkgのbinディレクトリが見つかりません({}): DLLコピーをスキップします",
            vcpkg_bin.display()
        );
        return;
    }

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string()));
    let proj_dll_dir = manifest_dir.join("ffmpeg_dlls");
    let _ = std::fs::create_dir_all(&proj_dll_dir);

    let Ok(entries) = std::fs::read_dir(&vcpkg_bin) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("dll") {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        if !is_runtime_dll(name) {
            continue;
        }
        let _ = std::fs::copy(&path, target_profile_dir.join(name));
        let _ = std::fs::copy(&path, proj_dll_dir.join(name));
    }
}

/// 実行時に必要な(=インストーラーで再配布する)DLLかどうか。vcpkgのbinには
/// pkgconf-*.dll のようなビルド専用ツールのDLLも入っているため、FFmpeg本体と
/// そのエンコーダー依存(libx264)だけに絞る。再配布対象のライセンスは
/// THIRD_PARTY_NOTICES.md を参照。
#[cfg(target_os = "windows")]
fn is_runtime_dll(name: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "avcodec-", "avdevice-", "avfilter-", "avformat-", "avutil-", "swresample-", "swscale-", "postproc-",
        "libx264-",
    ];
    PREFIXES.iter().any(|p| name.starts_with(p))
}

