use std::sync::Arc;

/// Noto Sans JP(SIL OFL 1.1、assets/fonts/配下に同梱)をフォールバックフォントとして
/// 登録する。eguiの`default_fonts`はラテン文字のみカバーしているため、これが無いと
/// 日本語テキストが「豆腐」(□の羅列)になる。
pub fn setup(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();

    fonts.font_data.insert(
        "noto_sans_jp".to_owned(),
        Arc::new(egui::FontData::from_static(include_bytes!("../assets/fonts/NotoSansJP-Regular.otf"))),
    );

    fonts.families.entry(egui::FontFamily::Proportional).or_default().push("noto_sans_jp".to_owned());
    fonts.families.entry(egui::FontFamily::Monospace).or_default().push("noto_sans_jp".to_owned());

    ctx.set_fonts(fonts);
}
