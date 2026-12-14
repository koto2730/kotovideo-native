use crate::app::KotovideoApp;

impl KotovideoApp {
    pub(crate) fn export_pane_ui(&mut self, ui: &mut egui::Ui) {
        ui.heading("書き出し・シーケンス編集");

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.label(format!("登録クリップ数: {}件", self.sequence_clips.len()));

            let mut remove_seq_idx = None;
            let mut move_up_idx = None;
            let mut move_down_idx = None;
            let mut req_thumb_list = Vec::new();

            let len = self.sequence_clips.len();
            for (i, clip) in self.sequence_clips.iter_mut().enumerate() {
                ui.group(|ui| {
                    let thumb_key = (clip.path.clone(), (clip.in_point.max(0.0) * 1000.0) as u64);
                    ui.horizontal(|ui| {
                        ui.label(format!("#{}", i + 1));
                        if let Some(tex) = self.thumbnails.get(&thumb_key) {
                            ui.add(egui::Image::new((tex.id(), tex.size_vec2())).fit_to_exact_size(egui::vec2(44.0, 25.0)));
                        } else {
                            req_thumb_list.push((clip.path.clone(), clip.in_point));
                        }
                        ui.label(&clip.file_name);
                        if i > 0 && ui.button("▲").clicked() {
                            move_up_idx = Some(i);
                        }
                        if i + 1 < len && ui.button("▼").clicked() {
                            move_down_idx = Some(i);
                        }
                        if ui.button("×").clicked() {
                            remove_seq_idx = Some(i);
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(format!("{:.2}s〜{:.2}s (計{:.2}s)", clip.in_point, clip.out_point, clip.out_point - clip.in_point));
                        if !clip.effect_regions.is_empty() {
                            ui.label(format!("エフェクト:{}件", clip.effect_regions.len()));
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("INフェード:");
                        ui.add(egui::DragValue::new(&mut clip.fade_in).speed(0.1).range(0.0..=5.0).suffix("s"));
                        ui.label("OUTフェード:");
                        ui.add(egui::DragValue::new(&mut clip.fade_out).speed(0.1).range(0.0..=5.0).suffix("s"));
                    });
                    if i + 1 < len {
                        ui.horizontal(|ui| {
                            ui.label("次へのトランジション:");
                            egui::ComboBox::from_id_salt(("seq_trans", i))
                                .selected_text(match clip.transition_type.as_str() {
                                    "fade" => "クロスフェード",
                                    "dissolve" => "ディゾルブ",
                                    "wipeleft" => "ワイプ (左)",
                                    "slideleft" => "スライド (左)",
                                    "circleopen" => "サークルオープン",
                                    "pixelize" => "ピクセレイト",
                                    "none" => "カット(なし)",
                                    _ => &clip.transition_type,
                                })
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut clip.transition_type, "fade".to_string(), "クロスフェード");
                                    ui.selectable_value(&mut clip.transition_type, "dissolve".to_string(), "ディゾルブ");
                                    ui.selectable_value(&mut clip.transition_type, "wipeleft".to_string(), "ワイプ (左)");
                                    ui.selectable_value(&mut clip.transition_type, "slideleft".to_string(), "スライド (左)");
                                    ui.selectable_value(&mut clip.transition_type, "circleopen".to_string(), "サークルオープン");
                                    ui.selectable_value(&mut clip.transition_type, "pixelize".to_string(), "ピクセレイト");
                                    ui.selectable_value(&mut clip.transition_type, "none".to_string(), "カット(なし)");
                                });
                            ui.add(egui::DragValue::new(&mut clip.transition_duration).range(0.0..=5.0).speed(0.1).suffix("秒"));
                        });
                    }
                });
            }

            if let Some(i) = move_up_idx {
                self.sequence_clips.swap(i - 1, i);
            }
            if let Some(i) = move_down_idx {
                self.sequence_clips.swap(i, i + 1);
            }
            if let Some(i) = remove_seq_idx {
                self.sequence_clips.remove(i);
            }

            for (path, t) in req_thumb_list {
                self.request_thumbnail_at(path, t);
            }

            ui.add_space(6.0);
            ui.group(|ui| {
                ui.horizontal(|ui| {
                    ui.label("🔊 元動画の音量:");
                    ui.add(egui::Slider::new(&mut self.video_volume, 0.0..=2.0).suffix("x"));
                });
                ui.horizontal(|ui| {
                    ui.label("🎵 BGM音声トラック:");
                    if let Some(path) = self.bgm_path.clone() {
                        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("bgm");
                        ui.label(name);
                        if ui.button("❌ 解除").clicked() {
                            self.bgm_path = None;
                        }
                    } else {
                        if ui.button("📂 BGM選択…").clicked() {
                            if let Some(path) = rfd::FileDialog::new()
                                .add_filter("Audio File", &["mp3", "wav", "m4a", "aac", "flac", "ogg"])
                                .pick_file()
                            {
                                self.bgm_path = Some(path);
                            }
                        }
                    }
                });
                if self.bgm_path.is_some() {
                    ui.horizontal(|ui| {
                        ui.label("BGM音量:");
                        ui.add(egui::Slider::new(&mut self.bgm_volume, 0.0..=2.0).suffix("x"));
                    });
                }
            });

            ui.add_space(6.0);
            ui.group(|ui| {
                ui.label("🎥 出力動画の設定:");
                ui.horizontal(|ui| {
                    ui.label("解像度:");
                    egui::ComboBox::from_id_salt("export_res_combo")
                        .selected_text(match self.export_res_preset.as_str() {
                            "1080p" => "1920 × 1080 (1080p)",
                            "720p" => "1280 × 720 (720p)",
                            "4k" => "3840 × 2160 (4K)",
                            "sd" => "640 × 360 (SD)",
                            "first" => "🎞 最初の素材に合わせる",
                            "custom" => "✏ カスタム",
                            _ => &self.export_res_preset,
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.export_res_preset, "1080p".to_string(), "1920 × 1080 (1080p)");
                            ui.selectable_value(&mut self.export_res_preset, "720p".to_string(), "1280 × 720 (720p)");
                            ui.selectable_value(&mut self.export_res_preset, "4k".to_string(), "3840 × 2160 (4K)");
                            ui.selectable_value(&mut self.export_res_preset, "sd".to_string(), "640 × 360 (SD)");
                            ui.selectable_value(&mut self.export_res_preset, "first".to_string(), "🎞 最初の素材に合わせる");
                            ui.selectable_value(&mut self.export_res_preset, "custom".to_string(), "✏ カスタム");
                        });
                });
                if self.export_res_preset == "custom" {
                    ui.horizontal(|ui| {
                        ui.label("サイズ:");
                        ui.add(egui::DragValue::new(&mut self.export_custom_width).speed(2).range(16..=7680).suffix("px"));
                        ui.label("×");
                        ui.add(egui::DragValue::new(&mut self.export_custom_height).speed(2).range(16..=4320).suffix("px"));
                    });
                }

                ui.horizontal(|ui| {
                    ui.label("フレームレート:");
                    egui::ComboBox::from_id_salt("export_fps_combo")
                        .selected_text(match self.export_fps_preset.as_str() {
                            "30" => "30.0 fps",
                            "60" => "60.0 fps",
                            "24" => "24.0 fps",
                            "first" => "🎞 最初の素材に合わせる",
                            "custom" => "✏ カスタム",
                            _ => &self.export_fps_preset,
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.export_fps_preset, "30".to_string(), "30.0 fps");
                            ui.selectable_value(&mut self.export_fps_preset, "60".to_string(), "60.0 fps");
                            ui.selectable_value(&mut self.export_fps_preset, "24".to_string(), "24.0 fps");
                            ui.selectable_value(&mut self.export_fps_preset, "first".to_string(), "🎞 最初の素材に合わせる");
                            ui.selectable_value(&mut self.export_fps_preset, "custom".to_string(), "✏ カスタム");
                        });
                });
                if self.export_fps_preset == "custom" {
                    ui.horizontal(|ui| {
                        ui.label("FPS:");
                        ui.add(egui::DragValue::new(&mut self.export_custom_fps).speed(0.5).range(1.0..=120.0).suffix("fps"));
                    });
                }

                let (target_w, target_h, target_fps) = self.get_export_target_params();
                ui.colored_label(
                    egui::Color32::from_rgb(120, 200, 255),
                    format!("書き出し目標: {target_w}×{target_h} / {target_fps:.1}fps"),
                );
            });

            ui.add_space(8.0);
            ui.separator();
            ui.horizontal(|ui| {
                let can_seq = !self.sequence_clips.is_empty() && !self.sequence_exporting;
                if ui
                    .add_enabled(can_seq, egui::Button::new("🎬 MP4 動画を書き出し…").min_size(egui::vec2(160.0, 32.0)))
                    .clicked()
                {
                    if let Some(output) = rfd::FileDialog::new()
                        .set_file_name("output.mp4")
                        .add_filter("MP4 Video", &["mp4"])
                        .save_file()
                    {
                        self.start_sequence_export(output.to_string_lossy().to_string());
                    }
                }
            });

            if self.sequence_exporting {
                ui.add_space(4.0);
                let (p, t) = self.sequence_export_progress.unwrap_or((0.0, 1.0));
                ui.add(egui::ProgressBar::new((p / t.max(0.001)) as f32).show_percentage());
            }

            if let Some(result) = &self.sequence_export_result {
                ui.add_space(4.0);
                match result {
                    Ok(msg) => {
                        ui.colored_label(egui::Color32::from_rgb(80, 180, 80), msg);
                    }
                    Err(e) => {
                        ui.colored_label(egui::Color32::from_rgb(220, 80, 80), e);
                    }
                }
            }
        });
    }
}
