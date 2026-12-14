//! `ffmpeg-next`(vcpkg経由でリンクしたFFmpeg)による、外部ffmpegプロセスに一切頼らない
//! デコード・フィルタ・エンコードの実装。役割を2つに分けている:
//!
//! - [`FrameDecoder`]: スクラブ/再生用の「生の」デコード(フィルタ無し)。編集中のライブ
//!   プレビューは、ここで得たRGBAフレームに対してUI側(milestone 6)で簡易的な
//!   ボックスブラー/モザイクを直接適用する(旧Tauri版の`EffectRegionCanvasOverlay.tsx`と
//!   同じ「近似プレビュー」方式)。
//! - [`render_effect_preview`]/[`export`]: `effects::build_filter`が組み立てた
//!   filter_complex文字列を実際にlibavfilterへ渡して実行する、正確な(近似ではない)
//!   処理。1フレームだけのプレビュー生成と、実際の書き出しの両方で共有する。
use crate::effects::{build_filter, EffectRegion};
use ffmpeg_next as ffmpeg;

use ffmpeg::codec::{self, encoder};
use ffmpeg::decoder;
use ffmpeg::filter::Graph;
use ffmpeg::format::{self, Pixel};
use ffmpeg::media::Type as MediaType;
use ffmpeg::software::scaling::{context::Context as ScaleContext, flag::Flags as ScaleFlags};
use ffmpeg::util::frame::video::Video as VideoFrame;
use ffmpeg::{Dictionary, Rational};

/// デコード結果の1フレーム。RGBA、行に詰め(パディング無し)。
pub struct DecodedFrame {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// このクリップ内での絶対時刻(秒)。
    pub pts_seconds: f64,
}

/// 静止画像ファイルを RGBA の DecodedFrame として読み込む。
pub fn load_image_frame(path: &str) -> Result<DecodedFrame, String> {
    let img = image::open(path).map_err(|e| format!("画像を開けませんでした: {e}"))?.to_rgba8();
    let (width, height) = img.dimensions();
    Ok(DecodedFrame {
        rgba: img.into_raw(),
        width,
        height,
        pts_seconds: 0.0,
    })
}

pub(crate) fn video_error(context: &str, e: ffmpeg::Error) -> String {
    format!("{context}: {e}")
}

/// デコード済み(YUV等)フレームをRGBAへ変換し、パディング無しの連続バイト列として取り出す。
fn scale_to_rgba(scaler: &mut ScaleContext, decoded: &VideoFrame, pts_seconds: f64) -> Result<DecodedFrame, String> {
    let mut rgba = VideoFrame::empty();
    scaler.run(decoded, &mut rgba).map_err(|e| video_error("スケーリングに失敗しました", e))?;

    let width = rgba.width();
    let height = rgba.height();
    let stride = rgba.stride(0);
    let data = rgba.data(0);
    let row_bytes = width as usize * 4;
    let mut out = vec![0u8; row_bytes * height as usize];
    for row in 0..height as usize {
        let src = &data[row * stride..row * stride + row_bytes];
        out[row * row_bytes..row * row_bytes + row_bytes].copy_from_slice(src);
    }

    Ok(DecodedFrame { rgba: out, width, height, pts_seconds })
}

/// スクラブ・再生用の生デコード(フィルタ無し)。1本のクリップにつき1つ開く。
pub struct FrameDecoder {
    ictx: format::context::Input,
    decoder: decoder::Video,
    scaler: ScaleContext,
    video_stream_index: usize,
    time_base: Rational,
}

impl FrameDecoder {
    pub fn open(path: &str) -> Result<Self, String> {
        ffmpeg::init().map_err(|e| video_error("ffmpegの初期化に失敗しました", e))?;

        let ictx = format::input(path).map_err(|e| video_error("動画を開けませんでした", e))?;
        let stream = ictx
            .streams()
            .best(MediaType::Video)
            .ok_or_else(|| "映像ストリームが見つかりません".to_string())?;
        let video_stream_index = stream.index();
        let time_base = stream.time_base();

        let decoder = codec::context::Context::from_parameters(stream.parameters())
            .map_err(|e| video_error("デコーダの初期化に失敗しました", e))?
            .decoder()
            .video()
            .map_err(|e| video_error("映像デコーダを開けませんでした", e))?;

        let scaler = ScaleContext::get(
            decoder.format(),
            decoder.width(),
            decoder.height(),
            Pixel::RGBA,
            decoder.width(),
            decoder.height(),
            ScaleFlags::BILINEAR,
        )
        .map_err(|e| video_error("スケーラの初期化に失敗しました", e))?;

        Ok(Self { ictx, decoder, scaler, video_stream_index, time_base })
    }

    pub fn width(&self) -> u32 {
        self.decoder.width()
    }

    pub fn height(&self) -> u32 {
        self.decoder.height()
    }

    fn pts_to_seconds(&self, pts: i64) -> f64 {
        pts as f64 * (self.time_base.numerator() as f64 / self.time_base.denominator() as f64)
    }

    /// 次にデコードできるフレームを1枚返す(ファイル末尾に達したら`None`)。
    pub fn read_frame(&mut self) -> Result<Option<DecodedFrame>, String> {
        let mut decoded = VideoFrame::empty();
        if self.decoder.receive_frame(&mut decoded).is_ok() {
            let pts = decoded.timestamp().map(|p| self.pts_to_seconds(p)).unwrap_or(0.0);
            return Ok(Some(scale_to_rgba(&mut self.scaler, &decoded, pts)?));
        }

        loop {
            match self.ictx.packets().next() {
                Some((stream, packet)) => {
                    if stream.index() != self.video_stream_index {
                        continue;
                    }
                    self.decoder
                        .send_packet(&packet)
                        .map_err(|e| video_error("デコードに失敗しました", e))?;
                    if self.decoder.receive_frame(&mut decoded).is_ok() {
                        let pts = decoded.timestamp().map(|p| self.pts_to_seconds(p)).unwrap_or(0.0);
                        return Ok(Some(scale_to_rgba(&mut self.scaler, &decoded, pts)?));
                    }
                }
                None => {
                    self.decoder.send_eof().ok();
                    if self.decoder.receive_frame(&mut decoded).is_ok() {
                        let pts = decoded.timestamp().map(|p| self.pts_to_seconds(p)).unwrap_or(0.0);
                        return Ok(Some(scale_to_rgba(&mut self.scaler, &decoded, pts)?));
                    }
                    return Ok(None);
                }
            }
        }
    }

    /// `seconds`の位置の直前キーフレームまでシークする。実際にその時刻のフレームを得るには、
    /// この後`read_frame`を(戻り値のpts_secondsが目的の時刻に達するまで)繰り返し呼ぶこと
    /// ([`seek_and_read`](Self::seek_and_read)はこれをまとめて行う)。
    pub fn seek_to(&mut self, seconds: f64) -> Result<(), String> {
        let ts = (seconds * f64::from(ffmpeg::ffi::AV_TIME_BASE)) as i64;
        self.ictx.seek(ts, ..ts).map_err(|e| video_error("シークに失敗しました", e))?;
        self.decoder.flush();
        Ok(())
    }

    /// `seconds`以上の時刻で最初に得られるフレームを1枚返す(スクラブ・コマ送り用)。
    /// GOP長によっては、対象時刻まで内部で複数フレーム分デコードし直す。
    pub fn seek_and_read(&mut self, seconds: f64) -> Result<Option<DecodedFrame>, String> {
        self.seek_to(seconds)?;
        loop {
            match self.read_frame()? {
                Some(frame) if frame.pts_seconds >= seconds - 1e-6 => return Ok(Some(frame)),
                Some(_) => continue,
                None => return Ok(None),
            }
        }
    }
}

/// `decoder`のフォーマット/サイズと`time_base`から、`filter_spec`(`effects::build_filter`の
/// 出力、入力ラベル"0:v"・出力ラベル"out"を前提)を実行するフィルタグラフを組み立てる。
pub(crate) fn build_graph(decoder: &decoder::Video, time_base: Rational, filter_spec: &str) -> Result<Graph, String> {
    let raw_pix_fmt: ffmpeg::ffi::AVPixelFormat = decoder.format().into();
    let mut graph = Graph::new();

    let buffer_args = format!(
        "video_size={}x{}:pix_fmt={}:time_base={}/{}:pixel_aspect={}/{}",
        decoder.width(),
        decoder.height(),
        raw_pix_fmt as i32,
        time_base.numerator(),
        time_base.denominator(),
        decoder.aspect_ratio().numerator().max(1),
        decoder.aspect_ratio().denominator().max(1),
    );
    let buffer_filter = ffmpeg::filter::find("buffer").ok_or_else(|| "bufferフィルタが見つかりません".to_string())?;
    graph
        .add(&buffer_filter, "0:v", &buffer_args)
        .map_err(|e| video_error("フィルタグラフの入力設定に失敗しました", e))?;

    let buffersink_filter =
        ffmpeg::filter::find("buffersink").ok_or_else(|| "buffersinkフィルタが見つかりません".to_string())?;
    graph
        .add(&buffersink_filter, "out", "")
        .map_err(|e| video_error("フィルタグラフの出力設定に失敗しました", e))?;

    let spec_str = filter_spec.trim();
    let spec_with_in = if spec_str.starts_with("[0:v]") {
        spec_str.to_string()
    } else if spec_str.starts_with('[') {
        if let Some(close_idx) = spec_str.find(']') {
            format!("[0:v]{}", &spec_str[close_idx + 1..])
        } else {
            format!("[0:v]{spec_str}")
        }
    } else {
        format!("[0:v]{spec_str}")
    };

    let full_spec = if spec_with_in.ends_with("[out]") {
        spec_with_in
    } else if spec_with_in.ends_with(']') {
        if let Some(open_idx) = spec_with_in.rfind('[') {
            format!("{}[out]", &spec_with_in[..open_idx])
        } else {
            format!("{spec_with_in}[out]")
        }
    } else {
        format!("{spec_with_in}[out]")
    };

    graph
        .output("0:v", 0)
        .and_then(|g| g.input("out", 0))
        .and_then(|g| g.parse(&full_spec))
        .map_err(|e| video_error("フィルタグラフの構築に失敗しました", e))?;
    graph.validate().map_err(|e| video_error("フィルタグラフの検証に失敗しました", e))?;

    Ok(graph)
}

/// `time`秒の位置の1フレームだけを、`regions`を実際に適用した状態でRGBAとして返す
/// (「プレビュー生成」ボタン用、近似ではなく実際のフィルタグラフを通す)。
pub fn render_effect_preview(input: &str, time: f64, regions: &[EffectRegion], fps: f64) -> Result<DecodedFrame, String> {
    ffmpeg::init().map_err(|e| video_error("ffmpegの初期化に失敗しました", e))?;
    let filter_spec = build_filter(regions, "0:v", "", "out", time, fps)?;

    let mut ictx = format::input(input).map_err(|e| video_error("動画を開けませんでした", e))?;
    let stream = ictx
        .streams()
        .best(MediaType::Video)
        .ok_or_else(|| "映像ストリームが見つかりません".to_string())?;
    let video_stream_index = stream.index();
    let stream_time_base = stream.time_base();

    let mut decoder = codec::context::Context::from_parameters(stream.parameters())
        .map_err(|e| video_error("デコーダの初期化に失敗しました", e))?
        .decoder()
        .video()
        .map_err(|e| video_error("映像デコーダを開けませんでした", e))?;

    let ts = (time * f64::from(ffmpeg::ffi::AV_TIME_BASE)) as i64;
    ictx.seek(ts, ..ts).map_err(|e| video_error("シークに失敗しました", e))?;
    decoder.flush();

    let mut graph = build_graph(&decoder, stream_time_base, &filter_spec)?;
    // フィルタグラフ自体はピクセルフォーマットを変換しない(decoderのネイティブ形式のまま
    // 出てくる)ため、スケーラの入力側フォーマットもRGBAではなくdecoder.format()にする
    // (実機テストで取り違えると`Input changed`エラーになることを確認済み)。
    let mut scaler = ScaleContext::get(
        decoder.format(),
        decoder.width(),
        decoder.height(),
        Pixel::RGBA,
        decoder.width(),
        decoder.height(),
        ScaleFlags::BILINEAR,
    )
    .map_err(|e| video_error("スケーラの初期化に失敗しました", e))?;

    let pts_to_seconds = |pts: i64| pts as f64 * (stream_time_base.numerator() as f64 / stream_time_base.denominator() as f64);

    let mut decoded = VideoFrame::empty();
    let mut filtered = VideoFrame::empty();
    loop {
        // デコーダ側に既に出力があれば先に処理する。
        while decoder.receive_frame(&mut decoded).is_ok() {
            graph
                .get("0:v")
                .ok_or_else(|| "フィルタグラフの入力コンテキストが見つかりません".to_string())?
                .source()
                .add(&decoded)
                .map_err(|e| video_error("フィルタへのフレーム投入に失敗しました", e))?;

            while graph
                .get("out")
                .ok_or_else(|| "フィルタグラフの出力コンテキストが見つかりません".to_string())?
                .sink()
                .frame(&mut filtered)
                .is_ok()
            {
                let pts = filtered.timestamp().map(pts_to_seconds).unwrap_or(0.0);
                if pts >= time - 1e-6 {
                    return scale_to_rgba(&mut scaler, &filtered, pts);
                }
            }
        }

        match ictx.packets().next() {
            Some((s, packet)) if s.index() == video_stream_index => {
                decoder.send_packet(&packet).map_err(|e| video_error("デコードに失敗しました", e))?;
            }
            Some(_) => continue,
            None => {
                return Err("指定時刻のフレームを取得できませんでした(末尾に達しました)".to_string());
            }
        }
    }
}

/// 書き出し進捗の通知(経過秒数/全体の秒数)。映像トラックのptsを基準に計算する。
pub struct ExportProgress {
    pub processed_seconds: f64,
    pub total_seconds: f64,
}

/// 音声デコーダの出力(ネイティブのサンプルフォーマット/レート/チャンネルレイアウト)を
/// エンコーダが要求する形式へ変換するためだけのフィルタグラフ(トリムはしない、
/// トリムは呼び出し側でフレームのpts比較により行う)。
///
/// 出力側の制約は`Sink::set_channel_layout`等(abuffersinkのAVOptionを直接叩く)ではなく、
/// 明示的な`aformat`フィルタで指定する。`ffmpeg-next` 9.0.0の`Sink::set_channel_layout`は
/// FFmpeg 7.x向けの`ffmpeg_7_0`分岐でも内部的に`"channel_layouts"`という(このFFmpegの
/// abuffersinkにはもう存在しない)オプション名を使っており、`av_opt_set`が黙って失敗した
/// まま処理が進み、後続のグラフ実行時にアクセス違反(セグフォルト)を起こすことを実機で
/// 確認した。`aformat`フィルタ自体のオプション名はこのAPI変更の影響を受けないため、
/// こちらを使う。
pub(crate) fn build_audio_resample_graph(decoder: &ffmpeg::decoder::Audio, sample_fmt_name: &str, sample_rate: u32) -> Result<Graph, String> {
    let mut graph = Graph::new();
    let ch_bits = if decoder.channel_layout().bits() != 0 {
        decoder.channel_layout().bits()
    } else {
        match decoder.channels() {
            1 => ffmpeg::ChannelLayout::MONO.bits(),
            _ => ffmpeg::ChannelLayout::STEREO.bits(),
        }
    };
    let args = format!(
        "time_base={}:sample_rate={}:sample_fmt={}:channel_layout=0x{:x}",
        decoder.time_base(),
        decoder.rate(),
        decoder.format().name(),
        ch_bits
    );
    graph
        .add(&ffmpeg::filter::find("abuffer").ok_or_else(|| "abufferフィルタが見つかりません".to_string())?, "in", &args)
        .map_err(|e| video_error("音声フィルタの入力設定に失敗しました", e))?;
    graph
        .add(
            &ffmpeg::filter::find("abuffersink").ok_or_else(|| "abuffersinkフィルタが見つかりません".to_string())?,
            "out",
            "",
        )
        .map_err(|e| video_error("音声フィルタの出力設定に失敗しました", e))?;

    let filter_spec = format!("aformat=sample_fmts={sample_fmt_name}:sample_rates={sample_rate}:channel_layouts=stereo,asetnsamples=1024:pad=0");
    graph
        .output("in", 0)
        .and_then(|g| g.input("out", 0))
        .and_then(|g| g.parse(&filter_spec))
        .map_err(|e| video_error("音声フィルタグラフの構築に失敗しました", e))?;
    graph.validate().map_err(|e| video_error("音声フィルタグラフの検証に失敗しました", e))?;
    Ok(graph)
}

#[derive(Clone)]
pub struct DecodedAudio {
    pub sample_rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
}

/// 動画ファイルから音声ストリームを44.1kHz Stereo f32 PCMとして一括デコードする。
pub fn decode_entire_audio(path: &str) -> Result<Option<DecodedAudio>, String> {
    ffmpeg::init().map_err(|e| video_error("ffmpegの初期化に失敗しました", e))?;
    let mut ictx = match format::input(path) {
        Ok(c) => c,
        Err(_) => return Ok(None),
    };
    let audio_stream = match ictx.streams().best(MediaType::Audio) {
        Some(s) => s,
        None => return Ok(None),
    };
    let stream_index = audio_stream.index();
    let mut decoder = codec::context::Context::from_parameters(audio_stream.parameters())
        .map_err(|e| video_error("音声デコーダの初期化に失敗しました", e))?
        .decoder()
        .audio()
        .map_err(|e| video_error("音声デコーダを開けませんでした", e))?;

    let mut graph = build_audio_resample_graph(&decoder, "flt", 44100)?;
    let mut decoded_audio = ffmpeg::util::frame::audio::Audio::empty();
    let mut samples: Vec<f32> = Vec::new();

    let collect_filtered = |graph: &mut Graph, samples: &mut Vec<f32>| {
        let mut filtered = ffmpeg::util::frame::audio::Audio::empty();
        while graph.get("out").unwrap().sink().frame(&mut filtered).is_ok() {
            let n = filtered.samples();
            if n > 0 {
                if filtered.is_planar() {
                    let left = filtered.plane::<f32>(0);
                    let right = if filtered.planes() > 1 { filtered.plane::<f32>(1) } else { left };
                    for i in 0..n {
                        samples.push(left[i]);
                        samples.push(right[i]);
                    }
                } else {
                    let data = filtered.plane::<f32>(0);
                    samples.extend_from_slice(&data[0..n * 2]);
                }
            }
        }
    };

    for (s, packet) in ictx.packets() {
        if s.index() == stream_index {
            let _ = decoder.send_packet(&packet);
            while decoder.receive_frame(&mut decoded_audio).is_ok() {
                let _ = graph.get("in").unwrap().source().add(&decoded_audio);
                collect_filtered(&mut graph, &mut samples);
            }
        }
    }
    decoder.send_eof().ok();
    while decoder.receive_frame(&mut decoded_audio).is_ok() {
        let _ = graph.get("in").unwrap().source().add(&decoded_audio);
        collect_filtered(&mut graph, &mut samples);
    }
    graph.get("in").unwrap().source().flush().ok();
    collect_filtered(&mut graph, &mut samples);

    Ok(Some(DecodedAudio {
        sample_rate: 44100,
        channels: 2,
        samples,
    }))
}

/// `input`の`start`〜`end`区間を、`regions`があればそれを適用したうえでH.264(libx264)+
/// (音声トラックがあれば)AAC で `output`へ書き出す。
pub fn export(
    input: &str,
    output: &str,
    start: f64,
    end: f64,
    regions: &[EffectRegion],
    fps: f64,
    mut on_progress: impl FnMut(ExportProgress),
) -> Result<(), String> {
    if end <= start {
        return Err("OUT点はIN点より後である必要があります".to_string());
    }
    ffmpeg::init().map_err(|e| video_error("ffmpegの初期化に失敗しました", e))?;

    let mut ictx = format::input(input).map_err(|e| video_error("動画を開けませんでした", e))?;

    let video_stream = ictx
        .streams()
        .best(MediaType::Video)
        .ok_or_else(|| "映像ストリームが見つかりません".to_string())?;
    let video_stream_index = video_stream.index();
    let video_time_base = video_stream.time_base();
    let video_parameters = video_stream.parameters();

    let audio_source = ictx
        .streams()
        .best(MediaType::Audio)
        .map(|s| (s.index(), s.time_base(), s.parameters()));

    let mut video_decoder = codec::context::Context::from_parameters(video_parameters)
        .map_err(|e| video_error("デコーダの初期化に失敗しました", e))?
        .decoder()
        .video()
        .map_err(|e| video_error("映像デコーダを開けませんでした", e))?;

    let is_gif = output.to_lowercase().ends_with(".gif");

    let has_regions = !regions.is_empty();
    let mut video_graph = if is_gif {
        let base_spec = if has_regions {
            build_filter(regions, "0:v", "", "raw_out", start, fps)?
        } else {
            "null [raw_out]".to_string()
        };
        let final_spec = crate::export::build_gif_filter_spec(&base_spec, "raw_out", "out", 15, 100);
        Some(build_graph(&video_decoder, video_time_base, &final_spec)?)
    } else if has_regions {
        let filter_spec = build_filter(regions, "0:v", "", "out", start, fps)?;
        Some(build_graph(&video_decoder, video_time_base, &filter_spec)?)
    } else {
        None
    };

    let video_graph_out_time_base = match &mut video_graph {
        Some(g) => g.get("out").unwrap().sink().time_base(),
        None => video_time_base,
    };

    let mut octx = format::output(output).map_err(|e| video_error("出力ファイルを作成できませんでした", e))?;
    let global_header = octx.format().flags().contains(format::Flags::GLOBAL_HEADER);

    // --- 映像エンコーダ ---
    let codec_vid = if is_gif {
        encoder::find(codec::Id::GIF).ok_or_else(|| "GIFエンコーダが見つかりません".to_string())?
    } else {
        encoder::find(codec::Id::H264).ok_or_else(|| "H.264エンコーダが見つかりません".to_string())?
    };

    let mut video_ost = octx
        .add_stream(codec_vid)
        .map_err(|e| video_error("出力ストリームの作成に失敗しました", e))?;
    let mut venc = codec::context::Context::new_with_codec(codec_vid)
        .encoder()
        .video()
        .map_err(|e| video_error("エンコーダの初期化に失敗しました", e))?;
    venc.set_height(video_decoder.height());
    venc.set_width(video_decoder.width());
    if is_gif {
        venc.set_format(Pixel::PAL8);
    } else {
        venc.set_format(Pixel::YUV420P);
    }
    venc.set_time_base(video_graph_out_time_base);
    venc.set_frame_rate(video_decoder.frame_rate());
    if global_header {
        venc.set_flags(codec::Flags::GLOBAL_HEADER);
    }
    let mut vopts = Dictionary::new();
    if !is_gif {
        vopts.set("preset", "veryfast");
        vopts.set("crf", "18");
    }
    let mut video_encoder = venc.open_with(vopts).map_err(|e| video_error("映像エンコーダを開けませんでした", e))?;
    video_ost.set_parameters(&video_encoder);
    let video_ost_index = video_ost.index();

    // --- 音声デコーダ/エンコーダ(音声トラックがある場合のみ、GIF時は除外) ---
    struct AudioPipeline {
        stream_index: usize,
        time_base: Rational,
        decoder: ffmpeg::decoder::Audio,
        encoder: ffmpeg::encoder::Audio,
        graph: Graph,
        ost_index: usize,
    }

    let mut audio = match if is_gif { None } else { audio_source } {
        Some((stream_index, time_base, parameters)) => {
            let decoder = codec::context::Context::from_parameters(parameters)
                .map_err(|e| video_error("音声デコーダの初期化に失敗しました", e))?
                .decoder()
                .audio()
                .map_err(|e| video_error("音声デコーダを開けませんでした", e))?;

            let codec_aac = encoder::find(codec::Id::AAC).ok_or_else(|| "AACエンコーダが見つかりません".to_string())?;
            let codec_audio = codec_aac.audio().map_err(|e| video_error("AACエンコーダの初期化に失敗しました", e))?;
            let mut ost = octx.add_stream(codec_aac).map_err(|e| video_error("音声出力ストリームの作成に失敗しました", e))?;
            let mut aenc = codec::context::Context::new_with_codec(codec_aac)
                .encoder()
                .audio()
                .map_err(|e| video_error("音声エンコーダの初期化に失敗しました", e))?;

            // チャンネルレイアウトはstereo固定(音声フィルタグラフ側のaformatでも
            // stereoに揃えているため、ここもそれに合わせる。kotovideoのsequence.rsが
            // 音声正規化で常にstereoへ揃えているのと同じ方針)。
            aenc.set_rate(decoder.rate() as i32);
            aenc.set_channel_layout(ffmpeg::channel_layout::ChannelLayout::STEREO);
            let sample_fmt = codec_audio
                .formats()
                .ok_or_else(|| "AACエンコーダの対応フォーマットを取得できません".to_string())?
                .next()
                .ok_or_else(|| "AACエンコーダの対応フォーマットがありません".to_string())?;
            aenc.set_format(sample_fmt);
            aenc.set_bit_rate(decoder.bit_rate());
            aenc.set_time_base((1, decoder.rate() as i32));
            if global_header {
                aenc.set_flags(codec::Flags::GLOBAL_HEADER);
            }
            let encoder = aenc.open().map_err(|e| video_error("AACエンコーダを開けませんでした", e))?;
            ost.set_parameters(&encoder);
            let ost_index = ost.index();

            let graph = build_audio_resample_graph(&decoder, sample_fmt.name(), encoder.rate())?;

            Some(AudioPipeline { stream_index, time_base, decoder, encoder, graph, ost_index })
        }
        None => None,
    };

    octx.write_header().map_err(|e| video_error("出力ヘッダの書き込みに失敗しました", e))?;
    let video_ost_time_base = octx.stream(video_ost_index).unwrap().time_base();
    let audio_ost_time_base = audio.as_ref().map(|a| octx.stream(a.ost_index).unwrap().time_base());

    let start_ts = (start * f64::from(ffmpeg::ffi::AV_TIME_BASE)) as i64;
    ictx.seek(start_ts, ..start_ts).map_err(|e| video_error("シークに失敗しました", e))?;
    video_decoder.flush();
    if let Some(a) = &mut audio {
        a.decoder.flush();
    }

    let rational_to_seconds = |r: Rational| r.numerator() as f64 / r.denominator() as f64;
    let video_pts_to_seconds = |pts: i64| pts as f64 * rational_to_seconds(video_time_base);

    let send_video_frame = |video_encoder: &mut encoder::Video, octx: &mut format::context::Output, frame: &VideoFrame| -> Result<(), String> {
        video_encoder.send_frame(frame).map_err(|e| video_error("映像エンコードに失敗しました", e))?;
        let mut encoded = ffmpeg::Packet::empty();
        while video_encoder.receive_packet(&mut encoded).is_ok() {
            encoded.set_stream(video_ost_index);
            encoded.rescale_ts(video_graph_out_time_base, video_ost_time_base);
            encoded
                .write_interleaved(octx)
                .map_err(|e| video_error("映像パケットの書き込みに失敗しました", e))?;
        }
        Ok(())
    };

    let total_seconds = end - start;
    let mut decoded_video = VideoFrame::empty();
    let mut reached_end = false;

    'demux: loop {
        let Some((s, packet)) = ictx.packets().next() else { break };

        if s.index() == video_stream_index {
            video_decoder.send_packet(&packet).map_err(|e| video_error("デコードに失敗しました", e))?;

            while video_decoder.receive_frame(&mut decoded_video).is_ok() {
                let pts = decoded_video.timestamp().map(video_pts_to_seconds).unwrap_or(0.0);
                if pts < start {
                    continue;
                }
                if pts >= end {
                    reached_end = true;
                    break 'demux;
                }

                match &mut video_graph {
                    Some(g) => {
                        g.get("0:v")
                            .ok_or_else(|| "フィルタグラフの入力コンテキストが見つかりません".to_string())?
                            .source()
                            .add(&decoded_video)
                            .map_err(|e| video_error("フィルタへのフレーム投入に失敗しました", e))?;
                        let mut filtered = VideoFrame::empty();
                        while g
                            .get("out")
                            .ok_or_else(|| "フィルタグラフの出力コンテキストが見つかりません".to_string())?
                            .sink()
                            .frame(&mut filtered)
                            .is_ok()
                        {
                            send_video_frame(&mut video_encoder, &mut octx, &filtered)?;
                        }
                    }
                    None => send_video_frame(&mut video_encoder, &mut octx, &decoded_video)?,
                }

                on_progress(ExportProgress { processed_seconds: (pts - start).min(total_seconds), total_seconds });
            }
            continue;
        }

        if let Some(a) = &mut audio {
            if s.index() == a.stream_index {
                a.decoder.send_packet(&packet).map_err(|e| video_error("音声デコードに失敗しました", e))?;
                let mut decoded_audio = ffmpeg::frame::Audio::empty();
                while a.decoder.receive_frame(&mut decoded_audio).is_ok() {
                    let pts = decoded_audio.timestamp().map(|p| p as f64 * rational_to_seconds(a.time_base)).unwrap_or(0.0);
                    if pts < start || pts >= end {
                        continue;
                    }
                    let ts = decoded_audio.timestamp();
                    decoded_audio.set_pts(ts);
                    a.graph
                        .get("in")
                        .ok_or_else(|| "音声フィルタの入力コンテキストが見つかりません".to_string())?
                        .source()
                        .add(&decoded_audio)
                        .map_err(|e| video_error("音声フィルタへのフレーム投入に失敗しました", e))?;

                    let mut filtered = ffmpeg::frame::Audio::empty();
                    while a
                        .graph
                        .get("out")
                        .ok_or_else(|| "音声フィルタの出力コンテキストが見つかりません".to_string())?
                        .sink()
                        .frame(&mut filtered)
                        .is_ok()
                    {
                        a.encoder.send_frame(&filtered).map_err(|e| video_error("音声エンコードに失敗しました", e))?;
                        let mut encoded = ffmpeg::Packet::empty();
                        while a.encoder.receive_packet(&mut encoded).is_ok() {
                            encoded.set_stream(a.ost_index);
                            encoded.rescale_ts(a.decoder.time_base(), audio_ost_time_base.unwrap());
                            encoded
                                .write_interleaved(&mut octx)
                                .map_err(|e| video_error("音声パケットの書き込みに失敗しました", e))?;
                        }
                    }
                }
            }
        }
    }

    let _ = reached_end;

    video_encoder.send_eof().ok();
    let mut encoded = ffmpeg::Packet::empty();
    while video_encoder.receive_packet(&mut encoded).is_ok() {
        encoded.set_stream(video_ost_index);
        encoded.rescale_ts(video_graph_out_time_base, video_ost_time_base);
        encoded
            .write_interleaved(&mut octx)
            .map_err(|e| video_error("映像パケットの書き込みに失敗しました", e))?;
    }

    if let Some(a) = &mut audio {
        a.encoder.send_eof().ok();
        let mut encoded = ffmpeg::Packet::empty();
        while a.encoder.receive_packet(&mut encoded).is_ok() {
            encoded.set_stream(a.ost_index);
            encoded.rescale_ts(a.decoder.time_base(), audio_ost_time_base.unwrap());
            encoded
                .write_interleaved(&mut octx)
                .map_err(|e| video_error("音声パケットの書き込みに失敗しました", e))?;
        }
    }

    octx.write_trailer().map_err(|e| video_error("出力トレイラの書き込みに失敗しました", e))?;

    on_progress(ExportProgress { processed_seconds: total_seconds, total_seconds });
    Ok(())
}

/// 指定された動画の `[start_time, end_time]` 区間からグレースケールフレームを取り出し、
/// `region_x`/`region_y`/`region_w`/`region_h` の領域をテンプレとして自動追尾を実行する。
pub fn track_region(
    path: &str,
    start_time: f64,
    end_time: f64,
    region_x: u32,
    region_y: u32,
    region_w: u32,
    region_h: u32,
    search_radius: i64,
) -> Result<Vec<crate::effects::TrackKeyframe>, String> {
    ffmpeg::init().map_err(|e| video_error("ffmpegの初期化に失敗しました", e))?;

    let mut ictx = format::input(path).map_err(|e| video_error("動画を開けませんでした", e))?;
    let stream = ictx
        .streams()
        .best(MediaType::Video)
        .ok_or_else(|| "映像ストリームが見つかりません".to_string())?;
    let stream_idx = stream.index();
    let time_base = stream.time_base();
    let avg_fps = f64::from(stream.avg_frame_rate());
    let fps = if avg_fps <= 0.0 { 30.0 } else { avg_fps };

    let mut decoder = codec::context::Context::from_parameters(stream.parameters())
        .map_err(|e| video_error("デコーダの初期化に失敗しました", e))?
        .decoder()
        .video()
        .map_err(|e| video_error("映像デコーダを開けませんでした", e))?;

    let width = decoder.width();
    let height = decoder.height();
    let mut scaler = ScaleContext::get(
        decoder.format(),
        width,
        height,
        Pixel::GRAY8,
        width,
        height,
        ScaleFlags::BILINEAR,
    )
    .map_err(|e| video_error("スケーラ作成に失敗しました", e))?;

    let seek_ts = (start_time * f64::from(time_base.denominator()) / f64::from(time_base.numerator())) as i64;
    let _ = ictx.seek(seek_ts, ..seek_ts);
    decoder.flush();

    let mut frames: Vec<Vec<u8>> = Vec::new();
    let mut decoded = VideoFrame::empty();

    let extract_frame = |decoded: &VideoFrame, scaler: &mut ScaleContext, frames: &mut Vec<Vec<u8>>| -> Result<(), String> {
        let mut gray = VideoFrame::empty();
        scaler.run(decoded, &mut gray).map_err(|e| video_error("スケーリングに失敗しました", e))?;
        let stride = gray.stride(0);
        let data = gray.data(0);
        let w = width as usize;
        let h = height as usize;
        let mut buf = vec![0u8; w * h];
        for row in 0..h {
            buf[row * w..(row + 1) * w].copy_from_slice(&data[row * stride..row * stride + w]);
        }
        frames.push(buf);
        Ok(())
    };

    'read_loop: for (str_ref, packet) in ictx.packets() {
        if str_ref.index() == stream_idx {
            decoder.send_packet(&packet).map_err(|e| video_error("パケット送信に失敗しました", e))?;
            while decoder.receive_frame(&mut decoded).is_ok() {
                let pts = decoded.pts().unwrap_or(0);
                let pts_sec = pts as f64 * f64::from(time_base.numerator()) / f64::from(time_base.denominator());
                if pts_sec > end_time + 0.1 {
                    break 'read_loop;
                }
                if pts_sec >= start_time - 0.05 {
                    extract_frame(&decoded, &mut scaler, &mut frames)?;
                    if frames.len() >= crate::tracking::MAX_FRAMES {
                        break 'read_loop;
                    }
                }
            }
        }
    }

    decoder.send_eof().ok();
    while decoder.receive_frame(&mut decoded).is_ok() {
        let pts = decoded.pts().unwrap_or(0);
        let pts_sec = pts as f64 * f64::from(time_base.numerator()) / f64::from(time_base.denominator());
        if pts_sec >= start_time - 0.05 && pts_sec <= end_time + 0.1 {
            extract_frame(&decoded, &mut scaler, &mut frames)?;
        }
    }

    if frames.is_empty() {
        return Err("追跡対象のフレームを取得できませんでした".to_string());
    }

    let tracked = crate::tracking::track_frames(
        frames.into_iter(),
        width as i64,
        height as i64,
        region_x as i64,
        region_y as i64,
        region_w as i64,
        region_h as i64,
        search_radius,
    );

    Ok(crate::tracking::downsample(&tracked, fps, start_time))
}

#[allow(dead_code)]
pub fn extract_thumbnail(path: &str, target_w: u32, target_h: u32) -> Result<(Vec<u8>, u32, u32), String> {
    extract_thumbnail_at_time(path, 0.0, target_w, target_h)
}

pub fn extract_thumbnail_at_time(path: &str, time: f64, target_w: u32, target_h: u32) -> Result<(Vec<u8>, u32, u32), String> {
    if crate::fs_tree::is_image_file(path) {
        let img = image::open(path).map_err(|e| format!("画像を開けませんでした: {e}"))?;
        let thumb = img.thumbnail_exact(target_w, target_h).to_rgba8();
        return Ok((thumb.into_raw(), target_w, target_h));
    }

    ffmpeg::init().map_err(|e| video_error("ffmpegの初期化に失敗しました", e))?;
    let mut decoder = FrameDecoder::open(path)?;
    if time > 0.05 {
        let _ = decoder.seek_to(time);
    }
    if let Some(frame) = decoder.read_frame()? {
        let mut scaler = ScaleContext::get(
            Pixel::RGBA,
            frame.width,
            frame.height,
            Pixel::RGBA,
            target_w,
            target_h,
            ScaleFlags::FAST_BILINEAR,
        )
        .map_err(|e| video_error("スケーラ作成に失敗しました", e))?;

        let mut src_vf = VideoFrame::new(Pixel::RGBA, frame.width, frame.height);
        let src_stride = src_vf.stride(0);
        let src_data = src_vf.data_mut(0);
        let src_w = frame.width as usize;
        let src_h = frame.height as usize;
        for row in 0..src_h {
            let src_row = &frame.rgba[row * src_w * 4..(row + 1) * src_w * 4];
            src_data[row * src_stride..row * src_stride + src_w * 4].copy_from_slice(src_row);
        }
        let mut dst_vf = VideoFrame::empty();
        scaler.run(&src_vf, &mut dst_vf).map_err(|e| video_error("リサイズに失敗しました", e))?;

        let stride = dst_vf.stride(0);
        let data = dst_vf.data(0);
        let w = target_w as usize;
        let h = target_h as usize;
        let mut rgba = vec![0u8; w * h * 4];
        for row in 0..h {
            let src_row = &data[row * stride..row * stride + w * 4];
            rgba[row * w * 4..(row + 1) * w * 4].copy_from_slice(src_row);
        }
        Ok((rgba, target_w, target_h))
    } else {
        Err("フレームを取得できませんでした".to_string())
    }
}

pub fn save_frame_as_image(
    rgba: &[u8],
    width: u32,
    height: u32,
    output_path: &str,
) -> Result<(), String> {
    let img_buf = image::RgbaImage::from_raw(width, height, rgba.to_vec())
        .ok_or_else(|| "画像バッファの作成に失敗しました".to_string())?;

    let path = std::path::Path::new(output_path);
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("png")
        .to_lowercase();

    let format = match ext.as_str() {
        "jpg" | "jpeg" => image::ImageFormat::Jpeg,
        "webp" => image::ImageFormat::WebP,
        _ => image::ImageFormat::Png,
    };

    img_buf
        .save_with_format(path, format)
        .map_err(|e| format!("画像の保存に失敗しました: {e}"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::effects::RegionShape;

    /// `#[ignore]`テスト用のサンプル動画のパス。環境変数`KOTOVIDEO_SAMPLE_DIR`の
    /// ディレクトリ配下の`name`を返す(testsrc.mp4: 640x360/30fps, smpte-bars.mp4)。
    pub(crate) fn sample(name: &str) -> String {
        let dir = std::env::var("KOTOVIDEO_SAMPLE_DIR")
            .expect("KOTOVIDEO_SAMPLE_DIR にサンプル動画のディレクトリを設定してください");
        std::path::Path::new(&dir).join(name).to_string_lossy().into_owned()
    }

    #[test]
    #[ignore]
    fn decodes_frames_in_order_and_seeks() {
        let mut dec = FrameDecoder::open(&sample("testsrc.mp4")).unwrap();
        assert_eq!((dec.width(), dec.height()), (640, 360));
        let f0 = dec.read_frame().unwrap().unwrap();
        assert!((f0.pts_seconds).abs() < 0.05);
        let f1 = dec.read_frame().unwrap().unwrap();
        assert!(f1.pts_seconds > f0.pts_seconds);

        let seeked = dec.seek_and_read(2.0).unwrap().unwrap();
        assert!(seeked.pts_seconds >= 2.0 - 1e-6);
        assert!(seeked.pts_seconds < 2.5);
    }

    #[test]
    #[ignore]
    fn renders_accurate_single_frame_preview_with_region() {
        let region = EffectRegion {
            x: 50,
            y: 50,
            width: 200,
            height: 150,
            effect: "blur".to_string(),
            intensity: 10.0,
            shape: RegionShape::Rectangle,
            track: None,
            ..Default::default()
        };
        let frame = render_effect_preview(&sample("testsrc.mp4"), 1.0, &[region], 30.0).unwrap();
        assert_eq!((frame.width, frame.height), (640, 360));
        assert!(frame.pts_seconds >= 1.0 - 1e-3);
    }

    #[test]
    #[ignore]
    fn exports_a_short_filtered_clip() {
        let region = EffectRegion {
            x: 50,
            y: 50,
            width: 200,
            height: 150,
            effect: "mosaic".to_string(),
            intensity: 15.0,
            shape: RegionShape::Rectangle,
            track: None,
            ..Default::default()
        };
        let out = std::env::temp_dir().join("kotovideo_native_media_test_export.mp4");
        let out_str = out.to_string_lossy().to_string();
        let mut last_progress = 0.0;
        export(&sample("testsrc.mp4"), &out_str, 0.5, 2.0, &[region], 30.0, |p| {
            assert!(p.processed_seconds <= p.total_seconds + 1e-6);
            last_progress = p.processed_seconds;
        })
        .unwrap();
        assert!(last_progress > 0.0);

        let meta = std::fs::metadata(&out).unwrap();
        assert!(meta.len() > 1000, "output file looks too small: {} bytes", meta.len());

        // 生成された書き出し結果自体が正しくデコードできることも確認する(映像・音声とも)。
        let mut check = FrameDecoder::open(&out_str).unwrap();
        let frame = check.read_frame().unwrap().unwrap();
        assert_eq!((frame.width, frame.height), (640, 360));

        let info = crate::probe::probe_video(&out_str).unwrap();
        assert!(info.has_audio, "書き出し結果に音声トラックが無い");
        assert!((info.duration - 1.5).abs() < 0.2, "書き出し結果の長さがおかしい: {}", info.duration);

        std::fs::remove_file(&out).ok();
    }
}
