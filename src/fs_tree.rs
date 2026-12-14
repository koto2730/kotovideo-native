use std::fs;
use std::path::Path;

const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mov", "mkv", "avi", "webm", "m4v", "wmv", "flv", "mpg", "mpeg", "ts",
];

const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "bmp",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntryInfo {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_video: bool,
    pub is_image: bool,
}

pub fn is_video_file(name: &str) -> bool {
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    VIDEO_EXTENSIONS.contains(&ext.as_str())
}

pub fn is_image_file(name: &str) -> bool {
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    IMAGE_EXTENSIONS.contains(&ext.as_str())
}

fn sort_entries(entries: &mut [DirEntryInfo]) {
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
}

/// CLI引数でフォルダーパスが渡されていれば返す(`kotovideo <フォルダー>` で起動した
/// 場合の初期表示用)。
pub fn get_startup_dir() -> Option<String> {
    std::env::args().nth(1).filter(|p| Path::new(p).is_dir())
}

pub fn list_dir(path: &str) -> Result<Vec<DirEntryInfo>, String> {
    let read_dir = fs::read_dir(path).map_err(|e| format!("フォルダーの読み込みに失敗しました: {e}"))?;

    let mut entries = Vec::new();
    for entry in read_dir {
        let entry = entry.map_err(|e| format!("エントリの読み込みに失敗しました: {e}"))?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let file_type = entry
            .file_type()
            .map_err(|e| format!("ファイル種別の取得に失敗しました: {e}"))?;
        let is_dir = file_type.is_dir();
        entries.push(DirEntryInfo {
            is_video: !is_dir && is_video_file(&name),
            is_image: !is_dir && is_image_file(&name),
            name,
            path: entry.path().to_string_lossy().to_string(),
            is_dir,
        });
    }

    sort_entries(&mut entries);
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, is_dir: bool) -> DirEntryInfo {
        DirEntryInfo {
            is_video: !is_dir && is_video_file(name),
            is_image: !is_dir && is_image_file(name),
            name: name.to_string(),
            path: name.to_string(),
            is_dir,
        }
    }

    #[test]
    fn detects_video_extensions_case_insensitively() {
        assert!(is_video_file("clip.mp4"));
        assert!(is_video_file("CLIP.MP4"));
        assert!(is_video_file("clip.MOV"));
        assert!(!is_video_file("readme.txt"));
        assert!(!is_video_file("no_extension"));
    }

    #[test]
    fn detects_image_extensions_case_insensitively() {
        assert!(is_image_file("photo.png"));
        assert!(is_image_file("PHOTO.JPG"));
        assert!(is_image_file("image.webp"));
        assert!(!is_image_file("clip.mp4"));
        assert!(!is_image_file("readme.txt"));
    }

    #[test]
    fn sorts_directories_before_files_then_alphabetically_ignoring_case() {
        let mut entries = vec![
            entry("banana.mp4", false),
            entry("Zeta", true),
            entry("apple.txt", false),
            entry("alpha", true),
        ];
        sort_entries(&mut entries);
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["alpha", "Zeta", "apple.txt", "banana.mp4"]);
    }
}
