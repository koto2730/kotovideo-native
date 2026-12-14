use crate::app::{EffectRegionUi, KotovideoApp};
use crate::effects::RegionShape;

fn is_region_active_at(region: &EffectRegionUi, time: f64) -> bool {
    if let Some(track) = &region.track {
        if track.len() >= 2 {
            let first = track.first().unwrap().t;
            let last = track.last().unwrap().t;
            return time >= first && time <= last;
        }
        return true;
    }
    match (region.start_time, region.end_time) {
        (Some(s), Some(e)) => time >= s && time <= e,
        (Some(s), None) => time >= s,
        (None, Some(e)) => time <= e,
        (None, None) => true,
    }
}

fn effect_label(effect: &str) -> &'static str {
    if effect == "mosaic" { "モザイク" } else { "ぼかし" }
}

impl KotovideoApp {
    pub(crate) fn preview_pane_ui(&mut self, ui: &mut egui::Ui) {
        let Some(path) = self.selected_file.clone() else {
            ui.centered_and_justified(|ui| ui.label("左のファイル一覧から動画を選んでください"));
            return;
        };

        if let Some(err) = &self.load_error {
            ui.colored_label(egui::Color32::from_rgb(220, 80, 80), format!("読み込みに失敗しました: {err}"));
            return;
        }

        // --- 再生の進行・近似プレビューテクスチャの更新 ---
        {
            let Some(player) = self.player.as_mut() else { return };
            player.tick(self.out_point);
            if player.take_dirty() {
                if let Some(frame) = player.current_frame() {
                    let mut rgba = frame.rgba.clone();
                    for region in &self.effect_regions {
                        if !is_region_active_at(region, frame.pts_seconds) {
                            continue;
                        }
                        let (mut rx, mut ry, rw, rh) = region.get_bounds_at(frame.pts_seconds);
                        rx = rx.clamp(0.0, (1.0 - rw).max(0.0));
                        ry = ry.clamp(0.0, (1.0 - rh).max(0.0));

                        let x0 = (rx * frame.width as f64).round().max(0.0) as u32;
                        let y0 = (ry * frame.height as f64).round().max(0.0) as u32;
                        let w = (rw * frame.width as f64).round().max(1.0) as u32;
                        let h = (rh * frame.height as f64).round().max(1.0) as u32;

                        let crop_x1 = (x0 + w).min(frame.width);
                        let crop_y1 = (y0 + h).min(frame.height);
                        let final_w = crop_x1.saturating_sub(x0);
                        let final_h = crop_y1.saturating_sub(y0);

                        if final_w > 0 && final_h > 0 {
                            crate::approx_effect::apply_region(&mut rgba, frame.width, frame.height, x0, y0, final_w, final_h, &region.effect, region.intensity);
                        }
                    }
                    let image = egui::ColorImage::from_rgba_unmultiplied([frame.width as usize, frame.height as usize], &rgba);
                    self.live_texture = Some(ui.ctx().load_texture("kotovideo-live", image, egui::TextureOptions::LINEAR));
                }
            }
        }

        let Some((width, height, fps, duration, current_time, playing)) =
            self.player.as_ref().map(|p| (p.width, p.height, p.fps, p.duration, p.current_time, p.playing))
        else {
            ui.label("読み込み中…");
            return;
        };

        ui.horizontal(|ui| {
            ui.label(path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
            ui.label(format!("{width}x{height} / {fps:.2}fps / {duration:.2}s"));
        });

        // --- 動画表示 + 範囲ドラッグ選択 ---
        if let Some(tex) = self.live_texture.clone() {
            let avail = ui.available_size();
            let max_h = (avail.y - self.bottom_pane_height - 30.0).max(80.0);
            let image = egui::Image::new((tex.id(), tex.size_vec2()))
                .max_size(egui::vec2(avail.x, max_h))
                .sense(egui::Sense::click_and_drag());
            let response = ui.add(image);
            let rect = response.rect;

            if self.selecting_region {
                if response.drag_started() {
                    self.drag_start = response.interact_pointer_pos();
                }
                if response.dragged() {
                    if let (Some(start), Some(cur)) = (self.drag_start, response.interact_pointer_pos()) {
                        let painter = ui.painter_at(rect);
                        let r = egui::Rect::from_two_pos(start, cur);
                        painter.rect_stroke(r, 0.0, egui::Stroke::new(2.0, egui::Color32::YELLOW), egui::StrokeKind::Middle);
                    }
                }
                if response.drag_stopped() {
                    if let (Some(start), Some(end)) = (self.drag_start, response.interact_pointer_pos()) {
                        let nx0 = ((start.x.min(end.x) - rect.min.x) / rect.width()).clamp(0.0, 1.0) as f64;
                        let ny0 = ((start.y.min(end.y) - rect.min.y) / rect.height()).clamp(0.0, 1.0) as f64;
                        let nw = (((start.x.max(end.x)).min(rect.max.x) - (start.x.min(end.x)).max(rect.min.x)) / rect.width()) as f64;
                        let nh = (((start.y.max(end.y)).min(rect.max.y) - (start.y.min(end.y)).max(rect.min.y)) / rect.height()) as f64;
                        if nw > 0.01 && nh > 0.01 {
                            self.effect_regions.push(EffectRegionUi {
                                shape: self.region_shape,
                                x: nx0,
                                y: ny0,
                                width: nw,
                                height: nh,
                                effect: self.next_effect.clone(),
                                intensity: self.next_intensity,
                                track: None,
                                start_time: Some(current_time),
                                end_time: None,
                            });
                            if let Some(p) = self.player.as_mut() {
                                p.mark_dirty();
                            }
                        }
                    }
                    self.drag_start = None;
                }
            }

            let painter = ui.painter_at(rect);
            for (i, region) in self.effect_regions.iter().enumerate() {
                let active = is_region_active_at(region, current_time);
                let (rx, ry, rw, rh) = region.get_bounds_at(current_time);
                let r = egui::Rect::from_min_size(
                    egui::pos2(rect.min.x + rx as f32 * rect.width(), rect.min.y + ry as f32 * rect.height()),
                    egui::vec2(rw as f32 * rect.width(), rh as f32 * rect.height()),
                );
                let alpha = if active { 255 } else { 90 };
                let color = if region.track.is_some() {
                    egui::Color32::from_rgba_unmultiplied(80, 220, 80, alpha)
                } else {
                    egui::Color32::from_rgba_unmultiplied(255, 179, 0, alpha)
                };
                painter.rect_stroke(r, 0.0, egui::Stroke::new(2.0, color), egui::StrokeKind::Middle);
                let text_pos = egui::pos2(
                    r.min.x.clamp(rect.min.x, rect.max.x - 20.0),
                    r.min.y.clamp(rect.min.y, rect.max.y - 15.0),
                );
                painter.text(text_pos, egui::Align2::LEFT_TOP, format!("#{}", i + 1), egui::FontId::proportional(12.0), color);
            }
        } else {
            ui.label("読み込み中…");
        }

        // --- 上下ペインの分割境界スプリッター (ドラッグで高さ調整可能) ---
        ui.add_space(2.0);
        let (splitter_rect, splitter_resp) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), 10.0),
            egui::Sense::click_and_drag(),
        );
        let is_hovered = splitter_resp.hovered();
        let is_dragged = splitter_resp.dragged();

        if is_hovered || is_dragged {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        }
        if is_dragged {
            let dy = ui.input(|i| i.pointer.delta().y);
            self.bottom_pane_height = (self.bottom_pane_height - dy).clamp(120.0, 750.0);
        }

        // スプリッターバーを描画
        let bar_color = if is_dragged {
            egui::Color32::from_rgb(80, 160, 255)
        } else if is_hovered {
            egui::Color32::from_rgb(140, 140, 160)
        } else {
            egui::Color32::from_rgb(70, 70, 80)
        };
        ui.painter().rect_filled(splitter_rect.shrink2(egui::vec2(0.0, 3.0)), 2.0, bar_color);
        ui.add_space(2.0);

        let bottom_height = self.bottom_pane_height;
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), bottom_height),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                // --- 再生コントロール ---
                ui.horizontal(|ui| {
                    if ui.button("⏮").on_hover_text("最初に戻る").clicked() {
                        if let Some(p) = self.player.as_mut() {
                            let _ = p.seek(0.0);
                        }
                    }
                    if ui.button("⏪").on_hover_text("逆再生 / 巻き戻し倍速 (-1x, -2x, -4x, -6x, -8x) [J]").clicked() {
                        if let Some(p) = self.player.as_mut() {
                            p.rewind_or_speedup();
                        }
                    }
                    if ui.button("◀|").on_hover_text("1コマ戻る [←]").clicked() {
                        if let Some(p) = self.player.as_mut() {
                            p.pause();
                            let _ = p.step_frames(-1);
                        }
                    }
                    if ui.button(if playing { "⏸" } else { "▶" }).on_hover_text("再生 / 一時停止 [Space/K]").clicked() {
                        if let Some(p) = self.player.as_mut() {
                            p.toggle_play();
                        }
                    }
                    if ui.button("|▶").on_hover_text("1コマ進む [→]").clicked() {
                        if let Some(p) = self.player.as_mut() {
                            p.pause();
                            let _ = p.step_frames(1);
                        }
                    }
                    if ui.button("⏩").on_hover_text("早送り倍速再生 (1x, 2x, 4x, 6x, 8x) [L]").clicked() {
                        if let Some(p) = self.player.as_mut() {
                            p.play_or_speedup();
                        }
                    }
                    if ui.button("⏭").on_hover_text("最後まで進める").clicked() {
                        if let Some(p) = self.player.as_mut() {
                            let _ = p.seek(p.duration);
                        }
                    }

                    let speed = self.player.as_ref().map(|p| p.playback_speed).unwrap_or(1.0);
                    if playing && speed.abs() != 1.0 {
                        ui.colored_label(egui::Color32::from_rgb(255, 180, 0), format!("{speed:+.0}x"));
                    }

                    ui.label(format!("{current_time:.2}s / {duration:.2}s"));

                    ui.add_space(8.0);
                    // 音量コントロール
                    let (muted, volume) = self.player.as_ref().map(|p| (p.muted, p.volume)).unwrap_or((false, 1.0));
                    let mute_btn_label = if muted || volume <= 0.0 { "🔇" } else { "🔊" };
                    if ui.button(mute_btn_label).on_hover_text(if muted { "ミュート解除" } else { "ミュート" }).clicked() {
                        if let Some(p) = self.player.as_mut() {
                            p.toggle_mute();
                        }
                    }
                    let mut cur_vol = volume;
                    ui.allocate_ui(egui::vec2(70.0, 20.0), |ui| {
                        if ui.add(egui::Slider::new(&mut cur_vol, 0.0..=1.0).show_value(false)).changed() {
                            if let Some(p) = self.player.as_mut() {
                                p.set_volume(cur_vol);
                            }
                        }
                    });

                    ui.add_space(8.0);
                    if ui.button("📸 フレームを保存…").on_hover_text("停止・表示中の1コマを画像(PNG / JPEG / WebP)として保存").clicked() {
                        if let Some(path) = rfd::FileDialog::new()
                            .set_file_name("frame.png")
                            .add_filter("PNG 画像 (*.png)", &["png"])
                            .add_filter("JPEG 画像 (*.jpg, *.jpeg)", &["jpg", "jpeg"])
                            .add_filter("WebP 画像 (*.webp)", &["webp"])
                            .save_file()
                        {
                            let path_str = path.to_string_lossy().to_string();
                            if let Err(e) = self.export_current_frame_image(path_str) {
                                self.load_error = Some(e);
                            }
                        }
                    }
                });

                let mut seek_time = current_time;
                if ui.add(egui::Slider::new(&mut seek_time, 0.0..=duration.max(0.01)).show_value(false)).changed() {
                    if let Some(p) = self.player.as_mut() {
                        p.pause();
                        let _ = p.seek(seek_time);
                    }
                }

                ui.horizontal(|ui| {
                    let is_image = self.player.as_ref().map(|p| p.is_image).unwrap_or(false);
                    if is_image {
                        ui.label("🖼 画像表示時間:");
                        let mut dur = self.out_point.unwrap_or(duration);
                        if ui.add(egui::DragValue::new(&mut dur).speed(0.1).range(0.1..=300.0).suffix("s")).changed() {
                            self.in_point = Some(0.0);
                            self.out_point = Some(dur);
                            if let Some(p) = self.player.as_mut() {
                                p.duration = dur;
                            }
                        }
                    } else {
                        if ui.button("IN点=現在 [I]").clicked() {
                            self.in_point = Some(current_time);
                        }
                        ui.label(format!("IN: {:.2}s", self.in_point.unwrap_or(0.0)));
                        if ui.button("OUT点=現在 [O]").clicked() {
                            self.out_point = Some(current_time);
                        }
                        ui.label(format!("OUT: {:.2}s", self.out_point.unwrap_or(duration)));

                        ui.separator();
                        if ui.button("✂ 現在位置でカット分割").on_hover_text("現在位置で動画をカット分割し、前半をシーケンスに追加して後半のIN点をセットします").clicked() {
                            self.out_point = Some(current_time);
                            self.add_current_to_sequence();
                            self.in_point = Some(current_time);
                            self.out_point = Some(duration);
                        }
                    }

                    if ui.button("➕ シーケンスに追加").on_hover_text("この素材をシーケンスに追加します").clicked() {
                        self.add_current_to_sequence();
                    }
                });

                self.timeline_ui(ui);

                ui.separator();
                self.effect_toolbar_ui(ui);
                ui.separator();
                self.effect_region_list_ui(ui);
            },
        );
    }

    fn effect_toolbar_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("新規エフェクト:");
            egui::ComboBox::from_id_salt("next_effect").selected_text(effect_label(&self.next_effect)).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.next_effect, "blur".to_string(), "ぼかし");
                ui.selectable_value(&mut self.next_effect, "mosaic".to_string(), "モザイク");
            });
            egui::ComboBox::from_id_salt("region_shape")
                .selected_text(if self.region_shape == RegionShape::Ellipse { "円形" } else { "矩形" })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.region_shape, RegionShape::Rectangle, "矩形");
                    ui.selectable_value(&mut self.region_shape, RegionShape::Ellipse, "円形");
                });
            ui.add(egui::DragValue::new(&mut self.next_intensity).range(1.0..=100.0).prefix("強度: "));
            ui.add(egui::DragValue::new(&mut self.track_search_radius).range(4..=150).prefix("追跡半径: ").suffix("px"));
        });

        ui.add_space(3.0);

        ui.horizontal(|ui| {
            ui.toggle_value(&mut self.selecting_region, "➕ 範囲を追加(画面ドラッグ)")
                .on_hover_text("動画画面上をドラッグしてぼかし・モザイクの範囲を選択します");
            if ui.button("🗑 すべてクリア").clicked() {
                self.effect_regions.clear();
                if let Some(p) = self.player.as_mut() {
                    p.mark_dirty();
                }
            }
        });
    }

    fn effect_region_list_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(format!("範囲一覧 ({}件)", self.effect_regions.len()));
        if let Some(err) = &self.tracking_error {
            ui.colored_label(egui::Color32::from_rgb(220, 80, 80), format!("追跡エラー: {err}"));
        }
        let mut remove_index = None;
        let mut track_index = None;
        let mut changed = false;

        ui.vertical(|ui| {
            ui.set_width(ui.available_width());
            for (i, region) in self.effect_regions.iter_mut().enumerate() {
                let is_tracking_this = self.tracking_in_progress == Some(i);
                ui.group(|ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.colored_label(egui::Color32::from_rgb(255, 190, 80), format!("#{}", i + 1));
                        egui::ComboBox::from_id_salt(("region_effect", i))
                            .selected_text(effect_label(&region.effect))
                            .width(60.0)
                            .show_ui(ui, |ui| {
                                if ui.selectable_value(&mut region.effect, "blur".to_string(), "ぼかし").changed() {
                                    changed = true;
                                }
                                if ui.selectable_value(&mut region.effect, "mosaic".to_string(), "モザイク").changed() {
                                    changed = true;
                                }
                            });
                        changed |= ui.add(egui::DragValue::new(&mut region.intensity).range(1.0..=100.0).prefix("強度: ").speed(1.0)).changed();

                        ui.separator();
                        ui.label("開始:");
                        let mut start = region.start_time.unwrap_or(0.0);
                        if ui.add(egui::DragValue::new(&mut start).speed(0.05).range(0.0..=99999.0).suffix("s")).changed() {
                            region.start_time = Some(start);
                            changed = true;
                        }
                        let mut has_end = region.end_time.is_some();
                        if ui.checkbox(&mut has_end, "終了:").changed() {
                            region.end_time = if has_end { Some(start + 1.0) } else { None };
                            changed = true;
                        }
                        if let Some(mut end) = region.end_time {
                            if ui.add(egui::DragValue::new(&mut end).speed(0.05).range(0.0..=99999.0).suffix("s")).changed() {
                                region.end_time = Some(end);
                                changed = true;
                            }
                        }

                        ui.separator();
                        let track_btn_text = if is_tracking_this {
                            "追跡中…"
                        } else if region.track.is_some() {
                            "再追跡"
                        } else {
                            "🎯 追跡"
                        };
                        if ui.add_enabled(self.tracking_in_progress.is_none(), egui::Button::new(track_btn_text)).clicked() {
                            track_index = Some(i);
                        }
                        if is_tracking_this {
                            ui.spinner();
                        }
                        if region.track.is_some() {
                            ui.colored_label(egui::Color32::from_rgb(80, 200, 80), "✓ 追跡済");
                        }

                        if ui.button("❌").on_hover_text("この範囲を削除").clicked() {
                            remove_index = Some(i);
                        }
                    });
                });
            }
        });
        if let Some(i) = track_index {
            self.start_tracking(i);
        }
        if let Some(i) = remove_index {
            self.effect_regions.remove(i);
            if let Some(p) = self.player.as_mut() {
                p.mark_dirty();
            }
        }
        if changed {
            if let Some(p) = self.player.as_mut() {
                p.mark_dirty();
            }
        }
    }

    fn timeline_ui(&mut self, ui: &mut egui::Ui) {
        if self.sequence_clips.is_empty() {
            return;
        }

        ui.group(|ui| {
            ui.horizontal(|ui| {
                ui.label(format!("🎞 タイムライン (全{}クリップ)", self.sequence_clips.len()));
                let total_dur: f64 = self.sequence_clips.iter().map(|c| (c.out_point - c.in_point).max(0.0)).sum();
                ui.colored_label(egui::Color32::from_rgb(100, 200, 255), format!("合計: {:.2}s", total_dur));
                if ui.button("🗑 全クリア").on_hover_text("タイムラインの全クリップを消去して初期化します").clicked() {
                    self.sequence_clips.clear();
                }
            });

            let mut swap_idx = None;
            let mut remove_idx = None;

            egui::ScrollArea::horizontal().auto_shrink([false, true]).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let len = self.sequence_clips.len();
                    for (i, clip) in self.sequence_clips.iter_mut().enumerate() {
                        let dur = (clip.out_point - clip.in_point).max(0.1);
                        let card_width = if clip.is_image {
                            160.0f32
                        } else {
                            (dur * 35.0).clamp(120.0, 320.0) as f32
                        };

                        ui.allocate_ui(egui::vec2(card_width, 68.0), |ui| {
                            ui.group(|ui| {
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        ui.colored_label(egui::Color32::from_rgb(255, 200, 80), format!("#{}", i + 1));
                                        ui.label(if clip.is_image { "🖼" } else { "🎬" });
                                        ui.label(&clip.file_name);
                                    });
                                    if clip.is_image {
                                        ui.horizontal(|ui| {
                                            ui.label("表示:");
                                            let mut image_dur = dur;
                                            if ui.add(egui::DragValue::new(&mut image_dur).speed(0.1).range(0.1..=300.0).suffix("s")).changed() {
                                                clip.in_point = 0.0;
                                                clip.out_point = image_dur;
                                            }
                                        });
                                    } else {
                                        ui.label(format!("{:.1}s〜{:.1}s ({:.1}s)", clip.in_point, clip.out_point, dur));
                                    }
                                    ui.horizontal(|ui| {
                                        if i > 0 && ui.button("◀").clicked() {
                                            swap_idx = Some((i - 1, i));
                                        }
                                        if i + 1 < len && ui.button("▶").clicked() {
                                            swap_idx = Some((i, i + 1));
                                        }
                                        if ui.button("🗑").on_hover_text("クリップを削除").clicked() {
                                            remove_idx = Some(i);
                                        }
                                    });
                                });
                            });
                        });
                    }
                });
            });

            if let Some((a, b)) = swap_idx {
                self.sequence_clips.swap(a, b);
            }
            if let Some(i) = remove_idx {
                self.sequence_clips.remove(i);
            }
        });
    }
}

