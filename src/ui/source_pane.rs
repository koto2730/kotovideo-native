use crate::app::KotovideoApp;
use crate::fs_tree;
use std::path::{Path, PathBuf};

impl KotovideoApp {
    pub(crate) fn source_pane_ui(&mut self, ui: &mut egui::Ui) {
        ui.heading("素材");

        ui.horizontal(|ui| {
            if ui.button("フォルダを開く…").clicked() {
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    self.work_dir = Some(dir);
                    self.save_app_settings();
                }
            }
        });

        ui.horizontal(|ui| {
            if ui.button("📂 プロジェクトを開く…").clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("kotovideo", &["kotovideo", "json"])
                    .pick_file()
                {
                    if let Err(e) = self.load_project_file(&path) {
                        self.load_error = Some(e);
                    }
                }
            }
            if ui.button("💾 プロジェクト保存…").clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .set_file_name("project.kotovideo")
                    .add_filter("kotovideo", &["kotovideo", "json"])
                    .save_file()
                {
                    if let Err(e) = self.save_project_file(&path) {
                        self.load_error = Some(e);
                    }
                }
            }
        });

        if let Some(dir) = self.work_dir.clone() {
            ui.label(dir.to_string_lossy().to_string());
            ui.separator();
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                dir_tree(ui, &dir, self);
            });
        } else {
            ui.label("フォルダを開いてください");
        }
    }
}

fn dir_tree(ui: &mut egui::Ui, dir: &Path, app: &mut KotovideoApp) {
    let entries = match fs_tree::list_dir(&dir.to_string_lossy()) {
        Ok(entries) => entries,
        Err(e) => {
            ui.colored_label(egui::Color32::from_rgb(220, 80, 80), e);
            return;
        }
    };

    for entry in entries {
        let entry_path = PathBuf::from(&entry.path);
        if entry.is_dir {
            egui::CollapsingHeader::new(&entry.name).id_salt(&entry.path).default_open(false).show(ui, |ui| {
                dir_tree(ui, &entry_path, app);
            });
        } else if entry.is_video || entry.is_image {
            let selected = app.selected_file.as_deref() == Some(entry_path.as_path());
            ui.horizontal(|ui| {
                let key = (entry_path.clone(), 0u64);
                if let Some(tex) = app.thumbnails.get(&key) {
                    ui.add(egui::Image::new((tex.id(), tex.size_vec2())).fit_to_exact_size(egui::vec2(28.0, 16.0)));
                } else {
                    app.request_thumbnail(entry_path.clone());
                    ui.label(if entry.is_image { "🖼" } else { "🎬" });
                }
                if ui.selectable_label(selected, &entry.name).clicked() {
                    app.select_file(entry_path);
                }
            });
        }
    }
}
