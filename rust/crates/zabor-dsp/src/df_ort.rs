use crate::denoiser::{DenoiserError, VoiceDenoiser};
use crate::filters::FRAME_LEN;
use df::{Complex32, DFState};
use flate2::read::GzDecoder;
use ort::environment::Environment;
use ort::logging::LogLevel;
use ort::memory::Allocator;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::{IoBinding, Session};
use ort::value::Tensor;
use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::sync::{Arc, Mutex, OnceLock};
use tar::Archive;

pub(crate) fn ort_environment() -> Result<&'static Environment, DenoiserError> {
    static ENV: OnceLock<Option<Environment>> = OnceLock::new();
    ENV.get_or_init(|| {
        ort::init()
            .with_name("zabor-dsp")
            .with_telemetry(false)
            .build()
            .ok()
    })
    .as_ref()
    .ok_or_else(|| DenoiserError::Init("ort environment init failed".into()))
}

struct DfConfig {
    sr: usize,
    fft_size: usize,
    hop_size: usize,
    nb_erb: usize,
    nb_df: usize,
    min_nb_erb_freqs: usize,
    df_order: usize,
    df_lookahead: usize,
    conv_lookahead: usize,
    conv_ch: usize,
    emb_hidden_dim: usize,
    df_hidden_dim: usize,
    alpha: f32,
}

fn calc_norm_alpha(sr: usize, hop_size: usize, tau: f32) -> f32 {
    let dt = hop_size as f32 / sr as f32;
    let alpha = (-dt / tau).exp();
    let mut a = 1.0_f32;
    let mut precision = 3_i32;
    while a >= 1.0 {
        let scale = 10_i32.pow(precision as u32) as f32;
        a = (alpha * scale).round() / scale;
        precision += 1;
    }
    a
}

fn parse_ini(text: &str) -> HashMap<(String, String), String> {
    let mut map = HashMap::new();
    let mut section = String::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            map.insert(
                (section.clone(), k.trim().to_ascii_lowercase()),
                v.trim().to_string(),
            );
        }
    }
    map
}

fn parse_df_config(ini_text: &str) -> Result<DfConfig, DenoiserError> {
    let ini = parse_ini(ini_text);
    let get_usize = |sec: &str, key: &str, fallback: Option<usize>| -> Result<usize, DenoiserError> {
        if let Some(v) = ini.get(&(sec.to_string(), key.to_string())) {
            v.parse::<usize>()
                .map_err(|_| DenoiserError::Init(format!("invalid {sec}.{key}")))
        } else if let Some(fb) = fallback {
            Ok(fb)
        } else {
            Err(DenoiserError::Init(format!("missing {sec}.{key}")))
        }
    };
    let sr = get_usize("df", "sr", None)?;
    let fft_size = get_usize("df", "fft_size", None)?;
    let hop_size = get_usize("df", "hop_size", None)?;
    let nb_erb = get_usize("df", "nb_erb", None)?;
    let nb_df = get_usize("df", "nb_df", None)?;
    let min_nb_erb_freqs = get_usize("df", "min_nb_erb_freqs", Some(2))?;
    let df_order = get_usize("df", "df_order", None)?;
    let df_lookahead = get_usize("df", "df_lookahead", Some(0))?;
    let conv_lookahead = get_usize("deepfilternet", "conv_lookahead", Some(0))?;
    let conv_ch = get_usize("deepfilternet", "conv_ch", Some(64))?;
    let emb_hidden_dim = get_usize("deepfilternet", "emb_hidden_dim", Some(512))?;
    let df_hidden_dim = get_usize("deepfilternet", "df_hidden_dim", Some(512))?;
    let alpha = if let Some(v) = ini.get(&("df".to_string(), "norm_alpha".to_string())) {
        v.parse::<f32>()
            .map_err(|_| DenoiserError::Init("invalid df.norm_alpha".into()))?
    } else {
        let tau = ini
            .get(&("df".to_string(), "norm_tau".to_string()))
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(1.0);
        calc_norm_alpha(sr, hop_size, tau)
    };
    Ok(DfConfig {
        sr,
        fft_size,
        hop_size,
        nb_erb,
        nb_df,
        min_nb_erb_freqs,
        df_order,
        df_lookahead,
        conv_lookahead,
        conv_ch,
        emb_hidden_dim,
        df_hidden_dim,
        alpha,
    })
}

fn read_varint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut shift = 0u32;
    let mut res = 0u64;
    while *pos < buf.len() && shift < 64 {
        let b = buf[*pos];
        *pos += 1;
        res |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Some(res);
        }
        shift += 7;
    }
    None
}

fn write_varint(out: &mut Vec<u8>, mut val: u64) {
    loop {
        let byte = (val & 0x7f) as u8;
        val >>= 7;
        if val != 0 {
            out.push(byte | 0x80);
        } else {
            out.push(byte);
            break;
        }
    }
}

fn write_field_varint(out: &mut Vec<u8>, field: u32, val: u64) {
    write_varint(out, u64::from(field << 3));
    write_varint(out, val);
}

fn write_field_bytes(out: &mut Vec<u8>, field: u32, data: &[u8]) {
    write_varint(out, u64::from((field << 3) | 2));
    write_varint(out, data.len() as u64);
    out.extend_from_slice(data);
}

fn write_raw_field(out: &mut Vec<u8>, field: u32, wire: u32, raw: &[u8]) {
    write_varint(out, u64::from((field << 3) | wire));
    if wire == 2 {
        write_varint(out, raw.len() as u64);
    }
    out.extend_from_slice(raw);
}

struct ProtoField<'a> {
    field: u32,
    wire: u32,
    bytes: &'a [u8],
}

fn iter_fields(buf: &[u8]) -> Result<Vec<ProtoField<'_>>, DenoiserError> {
    let mut pos = 0usize;
    let mut out = Vec::new();
    while pos < buf.len() {
        let tag = read_varint(buf, &mut pos)
            .ok_or_else(|| DenoiserError::Init("invalid onnx varint tag".into()))?;
        let field = (tag >> 3) as u32;
        let wire = (tag & 7) as u32;
        match wire {
            0 => {
                let start = pos;
                let _ = read_varint(buf, &mut pos)
                    .ok_or_else(|| DenoiserError::Init("invalid onnx varint".into()))?;
                out.push(ProtoField {
                    field,
                    wire,
                    bytes: &buf[start..pos],
                });
            }
            1 => {
                if pos + 8 > buf.len() {
                    return Err(DenoiserError::Init("truncated onnx fixed64".into()));
                }
                out.push(ProtoField {
                    field,
                    wire,
                    bytes: &buf[pos..pos + 8],
                });
                pos += 8;
            }
            2 => {
                let len = read_varint(buf, &mut pos)
                    .ok_or_else(|| DenoiserError::Init("invalid onnx length".into()))?
                    as usize;
                if pos + len > buf.len() {
                    return Err(DenoiserError::Init("truncated onnx bytes".into()));
                }
                out.push(ProtoField {
                    field,
                    wire,
                    bytes: &buf[pos..pos + len],
                });
                pos += len;
            }
            5 => {
                if pos + 4 > buf.len() {
                    return Err(DenoiserError::Init("truncated onnx fixed32".into()));
                }
                out.push(ProtoField {
                    field,
                    wire,
                    bytes: &buf[pos..pos + 4],
                });
                pos += 4;
            }
            _ => return Err(DenoiserError::Init("unsupported onnx wire type".into())),
        }
    }
    Ok(out)
}

fn make_value_info(name: &str, dims: &[usize], elem_type: u64) -> Vec<u8> {
    let mut dim_bytes = Vec::new();
    for &d in dims {
        let mut dim = Vec::new();
        write_field_varint(&mut dim, 1, d as u64);
        write_field_bytes(&mut dim_bytes, 1, &dim);
    }
    let mut tensor_type = Vec::new();
    write_field_varint(&mut tensor_type, 1, elem_type);
    write_field_bytes(&mut tensor_type, 2, &dim_bytes);
    let mut type_proto = Vec::new();
    write_field_bytes(&mut type_proto, 1, &tensor_type);
    let mut vi = Vec::new();
    write_field_bytes(&mut vi, 1, name.as_bytes());
    write_field_bytes(&mut vi, 2, &type_proto);
    vi
}

fn make_i64_initializer(name: &str, vals: &[i64]) -> Vec<u8> {
    let mut dims = Vec::new();
    write_varint(&mut dims, vals.len() as u64);
    let mut raw = Vec::with_capacity(vals.len() * 8);
    for &v in vals {
        raw.extend_from_slice(&v.to_le_bytes());
    }
    let mut t = Vec::new();
    write_field_bytes(&mut t, 1, &dims);
    write_field_varint(&mut t, 2, 7);
    write_field_bytes(&mut t, 8, name.as_bytes());
    write_field_bytes(&mut t, 9, &raw);
    t
}

fn make_int_attr(name: &str, val: i64) -> Vec<u8> {
    let mut a = Vec::new();
    write_field_bytes(&mut a, 1, name.as_bytes());
    write_field_varint(&mut a, 3, val as u64);
    write_field_varint(&mut a, 20, 2);
    a
}

fn make_node(op: &str, name: &str, ins: &[String], outs: &[String], attrs: &[Vec<u8>]) -> Vec<u8> {
    let mut node = Vec::new();
    for x in ins {
        write_field_bytes(&mut node, 1, x.as_bytes());
    }
    for x in outs {
        write_field_bytes(&mut node, 2, x.as_bytes());
    }
    write_field_bytes(&mut node, 3, name.as_bytes());
    write_field_bytes(&mut node, 4, op.as_bytes());
    for a in attrs {
        write_field_bytes(&mut node, 5, a);
    }
    node
}

struct StateSpec {
    in_name: String,
    out_name: String,
    shape: Vec<usize>,
}

fn patch_onnx_streaming(
    model_bytes: &[u8],
    pad_specs: &[(&str, [usize; 4])],
    gru_hidden: usize,
) -> Result<(Vec<u8>, Vec<StateSpec>), DenoiserError> {
    let top_fields = iter_fields(model_bytes)?;
    let mut new_model = Vec::with_capacity(model_bytes.len() + 8192);
    let mut specs = Vec::new();
    let mut pad_idx = 0usize;
    let mut gru_idx = 0usize;
    for tf in top_fields {
        if tf.field != 7 || tf.wire != 2 {
            write_raw_field(&mut new_model, tf.field, tf.wire, tf.bytes);
            continue;
        }
        let g_fields = iter_fields(tf.bytes)?;
        let mut new_graph = Vec::with_capacity(tf.bytes.len() + 8192);
        let mut extra_inits: Vec<Vec<u8>> = Vec::new();
        let mut extra_ins: Vec<Vec<u8>> = Vec::new();
        let mut extra_outs: Vec<Vec<u8>> = Vec::new();
        for gf in g_fields {
            if gf.field == 1 && gf.wire == 2 {
                let n_fields = iter_fields(gf.bytes)?;
                let mut ins = Vec::new();
                let mut outs = Vec::new();
                let mut nname = String::new();
                let mut op = String::new();
                let mut attrs = Vec::new();
                for nf in n_fields {
                    match (nf.field, nf.wire) {
                        (1, 2) => ins.push(String::from_utf8_lossy(nf.bytes).into_owned()),
                        (2, 2) => outs.push(String::from_utf8_lossy(nf.bytes).into_owned()),
                        (3, 2) => nname = String::from_utf8_lossy(nf.bytes).into_owned(),
                        (4, 2) => op = String::from_utf8_lossy(nf.bytes).into_owned(),
                        (5, 2) => attrs.push(nf.bytes.to_vec()),
                        _ => {}
                    }
                }
                if op == "Pad" {
                    if let Some(&(_, shape)) = pad_specs.iter().find(|(k, _)| *k == nname) {
                        let sin = format!("z_pad_in_{pad_idx}");
                        let sout = format!("z_pad_out_{pad_idx}");
                        pad_idx += 1;
                        let x_in = ins
                            .first()
                            .cloned()
                            .ok_or_else(|| DenoiserError::Init("pad missing input".into()))?;
                        let pad_out = outs
                            .first()
                            .cloned()
                            .ok_or_else(|| DenoiserError::Init("pad missing output".into()))?;
                        let concat = make_node(
                            "Concat",
                            &format!("z_concat_{pad_idx}"),
                            &[sin.clone(), x_in.clone()],
                            &[pad_out.clone()],
                            &[make_int_attr("axis", 2)],
                        );
                        write_field_bytes(&mut new_graph, 1, &concat);
                        let p = shape[2];
                        if p == 1 {
                            let id = make_node(
                                "Identity",
                                &format!("z_id_{pad_idx}"),
                                &[x_in],
                                &[sout.clone()],
                                &[],
                            );
                            write_field_bytes(&mut new_graph, 1, &id);
                        } else {
                            let st_n = format!("z_starts_{pad_idx}");
                            let en_n = format!("z_ends_{pad_idx}");
                            let ax_n = format!("z_axes_{pad_idx}");
                            extra_inits.push(make_i64_initializer(&st_n, &[1]));
                            extra_inits.push(make_i64_initializer(&en_n, &[(p + 1) as i64]));
                            extra_inits.push(make_i64_initializer(&ax_n, &[2]));
                            let sl = make_node(
                                "Slice",
                                &format!("z_slice_{pad_idx}"),
                                &[pad_out, st_n, en_n, ax_n],
                                &[sout.clone()],
                                &[],
                            );
                            write_field_bytes(&mut new_graph, 1, &sl);
                        }
                        extra_ins.push(make_value_info(&sin, &shape, 1));
                        extra_outs.push(make_value_info(&sout, &shape, 1));
                        specs.push(StateSpec {
                            in_name: sin,
                            out_name: sout,
                            shape: shape.to_vec(),
                        });
                        continue;
                    }
                } else if op == "GRU" {
                    let sin = format!("z_gru_in_{gru_idx}");
                    let sout = outs
                        .get(1)
                        .filter(|s| !s.is_empty())
                        .cloned()
                        .unwrap_or_else(|| format!("z_gru_out_{gru_idx}"));
                    gru_idx += 1;
                    while ins.len() < 6 {
                        ins.push(String::new());
                    }
                    ins[5] = sin.clone();
                    while outs.len() < 2 {
                        outs.push(String::new());
                    }
                    outs[1] = sout.clone();
                    let gru = make_node("GRU", &nname, &ins, &outs, &attrs);
                    write_field_bytes(&mut new_graph, 1, &gru);
                    let shape = [1, 1, gru_hidden];
                    extra_ins.push(make_value_info(&sin, &shape, 1));
                    extra_outs.push(make_value_info(&sout, &shape, 1));
                    specs.push(StateSpec {
                        in_name: sin,
                        out_name: sout,
                        shape: shape.to_vec(),
                    });
                    continue;
                }
            }
            write_raw_field(&mut new_graph, gf.field, gf.wire, gf.bytes);
        }
        for init in extra_inits {
            write_field_bytes(&mut new_graph, 5, &init);
        }
        for vi in extra_ins {
            write_field_bytes(&mut new_graph, 11, &vi);
        }
        for vi in extra_outs {
            write_field_bytes(&mut new_graph, 12, &vi);
        }
        write_field_bytes(&mut new_model, 7, &new_graph);
    }
    Ok((new_model, specs))
}

fn build_session(bytes: &[u8]) -> Result<Session, DenoiserError> {
    let env = ort_environment()?;
    Session::builder(env)
        .map_err(|e| DenoiserError::Init(format!("ort session builder: {e}")))?
        .with_intra_threads(1)
        .map_err(|e| DenoiserError::Init(format!("ort intra threads: {e}")))?
        .with_inter_threads(1)
        .map_err(|e| DenoiserError::Init(format!("ort inter threads: {e}")))?
        .with_parallel_execution(false)
        .map_err(|e| DenoiserError::Init(format!("ort parallel exec: {e}")))?
        .with_memory_pattern(true)
        .map_err(|e| DenoiserError::Init(format!("ort mem pattern: {e}")))?
        .with_log_level(LogLevel::Error)
        .map_err(|e| DenoiserError::Init(format!("ort log level: {e}")))?
        .with_optimization_level(GraphOptimizationLevel::All)
        .map_err(|e| DenoiserError::Init(format!("ort opt level: {e}")))?
        .commit_from_memory(bytes)
        .map_err(|e| DenoiserError::Init(format!("ort commit: {e}")))
}

fn alloc_zero_tensor(alloc: &Allocator, shape: &[usize]) -> Result<Tensor<f32>, DenoiserError> {
    let mut t = Tensor::<f32>::new(alloc, shape)
        .map_err(|e| DenoiserError::Init(format!("ort tensor alloc: {e}")))?;
    let (_, data) = t
        .try_extract_tensor_mut::<f32>()
        .map_err(|e| DenoiserError::Init(format!("ort tensor zero: {e}")))?;
    data.fill(0.0);
    Ok(t)
}

fn alloc_state_pair(
    alloc: &Allocator,
    specs: &[StateSpec],
) -> Result<[Vec<Tensor<f32>>; 2], DenoiserError> {
    let mut a = Vec::with_capacity(specs.len());
    let mut b = Vec::with_capacity(specs.len());
    for sp in specs {
        a.push(alloc_zero_tensor(alloc, &sp.shape)?);
        b.push(alloc_zero_tensor(alloc, &sp.shape)?);
    }
    Ok([a, b])
}

fn zero_state_pair(pair: &mut [Vec<Tensor<f32>>; 2]) -> Result<(), DenoiserError> {
    for bank in pair.iter_mut() {
        for t in bank.iter_mut() {
            let (_, data) = t
                .try_extract_tensor_mut::<f32>()
                .map_err(|_| DenoiserError::Process)?;
            data.fill(0.0);
        }
    }
    Ok(())
}

const COMFORT_DRY_MIX: f32 = 0.01;

fn map_df_strength(strength: f32) -> (Option<f32>, f32, bool) {
    let slider_db = if !strength.is_finite() {
        15.0
    } else if strength <= 1.0 {
        5.0 + 25.0 * strength.clamp(0.0, 1.0)
    } else {
        strength.clamp(5.0, 30.0)
    };
    let norm = ((slider_db - 5.0) / 25.0).clamp(0.0, 1.0);
    let atten_lim = if slider_db >= 29.5 {
        None
    } else {
        Some(10.0_f32.powf(-slider_db / 20.0))
    };
    let beta = 0.015 + 0.035 * norm;
    let hard_zero_mask = slider_db >= 29.5;
    (atten_lim, beta, hard_zero_mask)
}

pub struct DeepFilterOrtDenoiser {
    enc: Session,
    erb_dec: Session,
    df_dec: Session,
    enc_bindings: [IoBinding; 2],
    erb_bindings: [IoBinding; 2],
    df_bindings: [IoBinding; 2],
    enc_states: [Vec<Tensor<f32>>; 2],
    erb_states: [Vec<Tensor<f32>>; 2],
    df_states: [Vec<Tensor<f32>>; 2],
    enc_parity: usize,
    erb_parity: usize,
    df_parity: usize,
    feat_erb: Tensor<f32>,
    feat_spec: Tensor<f32>,
    lsnr_out: Tensor<f32>,
    m_out: Tensor<f32>,
    coefs_out: Tensor<f32>,
    df_state: DFState,
    nb_erb: usize,
    nb_df: usize,
    df_order: usize,
    alpha: f32,
    min_db_thresh: f32,
    max_db_erb_thresh: f32,
    max_db_df_thresh: f32,
    post_filter: bool,
    post_filter_beta: f32,
    atten_lim: Option<f32>,
    hard_zero_mask: bool,
    spec_buf: Vec<Complex32>,
    cplx_buf: Vec<Complex32>,
    m_zeros: Vec<f32>,
    rolling_spec_buf_y: VecDeque<Vec<Complex32>>,
    rolling_spec_buf_x: VecDeque<Vec<Complex32>>,
    skip_counter: usize,
    delay_samples: usize,
    label: &'static str,
}

struct PreparedDfModel {
    cfg: DfConfig,
    enc_patched: Vec<u8>,
    enc_specs: Vec<StateSpec>,
    erb_patched: Vec<u8>,
    erb_specs: Vec<StateSpec>,
    df_patched: Vec<u8>,
    df_specs: Vec<StateSpec>,
}

fn prepare_df_model(model_bytes: &[u8]) -> Result<PreparedDfModel, DenoiserError> {
    let gz = GzDecoder::new(model_bytes);
    let mut archive = Archive::new(gz);
    let mut enc_raw = Vec::new();
    let mut erb_raw = Vec::new();
    let mut df_raw = Vec::new();
    let mut ini_text = String::new();
    for entry in archive
        .entries()
        .map_err(|e| DenoiserError::Init(format!("tar entries: {e}")))?
    {
        let mut file = entry.map_err(|e| DenoiserError::Init(format!("tar entry: {e}")))?;
        let path = file
            .path()
            .map_err(|e| DenoiserError::Init(format!("tar path: {e}")))?
            .to_string_lossy()
            .into_owned();
        if path.ends_with("enc.onnx") {
            file.read_to_end(&mut enc_raw)
                .map_err(|e| DenoiserError::Init(format!("read enc: {e}")))?;
        } else if path.ends_with("erb_dec.onnx") {
            file.read_to_end(&mut erb_raw)
                .map_err(|e| DenoiserError::Init(format!("read erb_dec: {e}")))?;
        } else if path.ends_with("df_dec.onnx") {
            file.read_to_end(&mut df_raw)
                .map_err(|e| DenoiserError::Init(format!("read df_dec: {e}")))?;
        } else if path.ends_with("config.ini") {
            file.read_to_string(&mut ini_text)
                .map_err(|e| DenoiserError::Init(format!("read config: {e}")))?;
        }
    }
    if enc_raw.is_empty() || erb_raw.is_empty() || df_raw.is_empty() || ini_text.is_empty() {
        return Err(DenoiserError::Init("incomplete deepfilter archive".into()));
    }
    let cfg = parse_df_config(&ini_text)?;
    if cfg.sr != 48_000
        || cfg.hop_size != FRAME_LEN
        || cfg.df_lookahead != 0
        || cfg.conv_lookahead != 0
    {
        return Err(DenoiserError::Init(
            "ort backend requires 48kHz causal deepfilternet3-ll".into(),
        ));
    }
    let enc_pads = [
        ("/erb_conv0/0/Pad", [1, 1, 2, cfg.nb_erb]),
        ("/erb_conv1/0/Pad", [1, cfg.conv_ch, 1, cfg.nb_erb]),
        ("/erb_conv2/Pad", [1, cfg.conv_ch, 1, cfg.nb_erb / 2]),
        ("/erb_conv3/0/Pad", [1, cfg.conv_ch, 1, cfg.nb_erb / 4]),
        ("/df_conv0/0/Pad", [1, 2, 2, cfg.nb_df]),
        ("/df_conv1/Pad", [1, cfg.conv_ch, 1, cfg.nb_df]),
    ];
    let erb_pads = [
        ("/convt3/Pad", [1, cfg.conv_ch, 1, cfg.nb_erb / 4]),
        ("/conv0_out/0/Pad", [1, cfg.conv_ch, 1, cfg.nb_erb]),
    ];
    let df_pads = [(
        "/df_convp/df_convp.0/Pad",
        [1, cfg.conv_ch, cfg.df_order - 1, cfg.nb_df],
    )];
    let (enc_patched, enc_specs) = patch_onnx_streaming(&enc_raw, &enc_pads, cfg.emb_hidden_dim)?;
    let (erb_patched, erb_specs) = patch_onnx_streaming(&erb_raw, &erb_pads, cfg.emb_hidden_dim)?;
    let (df_patched, df_specs) = patch_onnx_streaming(&df_raw, &df_pads, cfg.df_hidden_dim)?;
    if enc_specs.len() != 7 || erb_specs.len() != 4 || df_specs.len() != 4 {
        return Err(DenoiserError::Init(
            "unexpected streaming state count in deepfilternet3-ll".into(),
        ));
    }
    Ok(PreparedDfModel {
        cfg,
        enc_patched,
        enc_specs,
        erb_patched,
        erb_specs,
        df_patched,
        df_specs,
    })
}

fn cached_df_model(model_bytes: &'static [u8]) -> Result<Arc<PreparedDfModel>, DenoiserError> {
    static CACHE: Mutex<Option<(usize, usize, Arc<PreparedDfModel>)>> = Mutex::new(None);
    let key = (model_bytes.as_ptr() as usize, model_bytes.len());
    if let Ok(guard) = CACHE.lock() {
        if let Some((ptr, len, ref prepared)) = *guard {
            if ptr == key.0 && len == key.1 {
                return Ok(prepared.clone());
            }
        }
    }
    let prepared = Arc::new(prepare_df_model(model_bytes)?);
    if let Ok(mut guard) = CACHE.lock() {
        *guard = Some((key.0, key.1, prepared.clone()));
    }
    Ok(prepared)
}

impl DeepFilterOrtDenoiser {
    pub fn from_static_bytes(
        model_bytes: &'static [u8],
        strength_db: f32,
        post_filter_beta: f32,
        label: &'static str,
    ) -> Result<Self, DenoiserError> {
        if !strength_db.is_finite() || !post_filter_beta.is_finite() {
            return Err(DenoiserError::Init("non-finite deepfilter params".into()));
        }
        let prepared = cached_df_model(model_bytes)?;
        Self::from_prepared(&prepared, strength_db, post_filter_beta, label)
    }

    pub fn from_bytes(
        model_bytes: &[u8],
        strength_db: f32,
        post_filter_beta: f32,
        label: &'static str,
    ) -> Result<Self, DenoiserError> {
        if !strength_db.is_finite() || !post_filter_beta.is_finite() {
            return Err(DenoiserError::Init("non-finite deepfilter params".into()));
        }
        let prepared = prepare_df_model(model_bytes)?;
        Self::from_prepared(&prepared, strength_db, post_filter_beta, label)
    }

    fn from_prepared(
        prepared: &PreparedDfModel,
        strength_db: f32,
        post_filter_beta: f32,
        label: &'static str,
    ) -> Result<Self, DenoiserError> {
        let cfg = &prepared.cfg;
        let enc_specs = &prepared.enc_specs;
        let erb_specs = &prepared.erb_specs;
        let df_specs = &prepared.df_specs;
        let n_freqs = cfg.fft_size / 2 + 1;
        let mut enc = build_session(&prepared.enc_patched)?;
        let mut erb_dec = build_session(&prepared.erb_patched)?;
        let mut df_dec = build_session(&prepared.df_patched)?;
        let alloc = Allocator::default();
        let feat_erb = alloc_zero_tensor(&alloc, &[1, 1, 1, cfg.nb_erb])?;
        let feat_spec = alloc_zero_tensor(&alloc, &[1, 2, 1, cfg.nb_df])?;
        let mut e0 = alloc_zero_tensor(&alloc, &[1, cfg.conv_ch, 1, cfg.nb_erb])?;
        let mut e1 = alloc_zero_tensor(&alloc, &[1, cfg.conv_ch, 1, cfg.nb_erb / 2])?;
        let mut e2 = alloc_zero_tensor(&alloc, &[1, cfg.conv_ch, 1, cfg.nb_erb / 4])?;
        let mut e3 = alloc_zero_tensor(&alloc, &[1, cfg.conv_ch, 1, cfg.nb_erb / 4])?;
        let mut emb = alloc_zero_tensor(&alloc, &[1, 1, cfg.emb_hidden_dim])?;
        let mut c0 = alloc_zero_tensor(&alloc, &[1, cfg.conv_ch, 1, cfg.nb_df])?;
        let mut lsnr_out = alloc_zero_tensor(&alloc, &[1, 1, 1])?;
        let mut m_out = alloc_zero_tensor(&alloc, &[1, 1, 1, cfg.nb_erb])?;
        let mut coefs_out = alloc_zero_tensor(&alloc, &[1, 1, cfg.nb_df, cfg.df_order * 2])?;
        let mut aux_out = alloc_zero_tensor(&alloc, &[1, 1, 1])?;
        let mut enc_states = alloc_state_pair(&alloc, &enc_specs)?;
        let mut erb_states = alloc_state_pair(&alloc, &erb_specs)?;
        let mut df_states = alloc_state_pair(&alloc, &df_specs)?;
        let bind_err = |e: ort::Error| DenoiserError::Init(format!("ort io binding: {e}"));
        let mut enc_b0 = enc.create_binding().map_err(bind_err)?;
        let mut enc_b1 = enc.create_binding().map_err(bind_err)?;
        for (parity, b) in [(&mut enc_b0), (&mut enc_b1)].into_iter().enumerate() {
            b.bind_input("feat_erb", &feat_erb).map_err(bind_err)?;
            b.bind_input("feat_spec", &feat_spec).map_err(bind_err)?;
            b.bind_output("e0", &mut e0).map_err(bind_err)?;
            b.bind_output("e1", &mut e1).map_err(bind_err)?;
            b.bind_output("e2", &mut e2).map_err(bind_err)?;
            b.bind_output("e3", &mut e3).map_err(bind_err)?;
            b.bind_output("emb", &mut emb).map_err(bind_err)?;
            b.bind_output("c0", &mut c0).map_err(bind_err)?;
            b.bind_output("lsnr", &mut lsnr_out).map_err(bind_err)?;
            let (in_bank, out_bank) = if parity == 0 {
                let (left, right) = enc_states.split_at_mut(1);
                (&left[0], &mut right[0])
            } else {
                let (left, right) = enc_states.split_at_mut(1);
                (&right[0], &mut left[0])
            };
            for (idx, sp) in enc_specs.iter().enumerate() {
                b.bind_input(sp.in_name.as_str(), &in_bank[idx])
                    .map_err(bind_err)?;
                b.bind_output(sp.out_name.as_str(), &mut out_bank[idx])
                    .map_err(bind_err)?;
            }
        }
        let mut erb_b0 = erb_dec.create_binding().map_err(bind_err)?;
        let mut erb_b1 = erb_dec.create_binding().map_err(bind_err)?;
        for (parity, b) in [(&mut erb_b0), (&mut erb_b1)].into_iter().enumerate() {
            b.bind_input("emb", &emb).map_err(bind_err)?;
            b.bind_input("e3", &e3).map_err(bind_err)?;
            b.bind_input("e2", &e2).map_err(bind_err)?;
            b.bind_input("e1", &e1).map_err(bind_err)?;
            b.bind_input("e0", &e0).map_err(bind_err)?;
            b.bind_output("m", &mut m_out).map_err(bind_err)?;
            let (in_bank, out_bank) = if parity == 0 {
                let (left, right) = erb_states.split_at_mut(1);
                (&left[0], &mut right[0])
            } else {
                let (left, right) = erb_states.split_at_mut(1);
                (&right[0], &mut left[0])
            };
            for (idx, sp) in erb_specs.iter().enumerate() {
                b.bind_input(sp.in_name.as_str(), &in_bank[idx])
                    .map_err(bind_err)?;
                b.bind_output(sp.out_name.as_str(), &mut out_bank[idx])
                    .map_err(bind_err)?;
            }
        }
        let mut df_b0 = df_dec.create_binding().map_err(bind_err)?;
        let mut df_b1 = df_dec.create_binding().map_err(bind_err)?;
        for (parity, b) in [(&mut df_b0), (&mut df_b1)].into_iter().enumerate() {
            b.bind_input("emb", &emb).map_err(bind_err)?;
            b.bind_input("c0", &c0).map_err(bind_err)?;
            b.bind_output("coefs", &mut coefs_out).map_err(bind_err)?;
            b.bind_output("302", &mut aux_out).map_err(bind_err)?;
            let (in_bank, out_bank) = if parity == 0 {
                let (left, right) = df_states.split_at_mut(1);
                (&left[0], &mut right[0])
            } else {
                let (left, right) = df_states.split_at_mut(1);
                (&right[0], &mut left[0])
            };
            for (idx, sp) in df_specs.iter().enumerate() {
                b.bind_input(sp.in_name.as_str(), &in_bank[idx])
                    .map_err(bind_err)?;
                b.bind_output(sp.out_name.as_str(), &mut out_bank[idx])
                    .map_err(bind_err)?;
            }
        }
        let _ = enc.run_binding(&enc_b0).map_err(bind_err)?;
        let _ = erb_dec.run_binding(&erb_b0).map_err(bind_err)?;
        let _ = df_dec.run_binding(&df_b0).map_err(bind_err)?;
        let mut df_state = DFState::new(
            cfg.sr,
            cfg.fft_size,
            cfg.hop_size,
            cfg.nb_erb,
            cfg.min_nb_erb_freqs,
        );
        df_state.init_norm_states(cfg.nb_df);
        let mut rolling_spec_buf_y = VecDeque::with_capacity(cfg.df_order);
        let mut rolling_spec_buf_x = VecDeque::with_capacity(cfg.df_order);
        for _ in 0..cfg.df_order {
            rolling_spec_buf_y.push_back(vec![Complex32::default(); n_freqs]);
            rolling_spec_buf_x.push_back(vec![Complex32::default(); n_freqs]);
        }
        let (atten_lim, default_beta, hard_zero_mask) = map_df_strength(strength_db);
        let beta = if post_filter_beta.is_finite() && post_filter_beta > 0.0 {
            post_filter_beta.clamp(0.0, 0.06)
        } else {
            default_beta
        };
        let mut this = Self {
            enc,
            erb_dec,
            df_dec,
            enc_bindings: [enc_b0, enc_b1],
            erb_bindings: [erb_b0, erb_b1],
            df_bindings: [df_b0, df_b1],
            enc_states,
            erb_states,
            df_states,
            enc_parity: 0,
            erb_parity: 0,
            df_parity: 0,
            feat_erb,
            feat_spec,
            lsnr_out,
            m_out,
            coefs_out,
            df_state,
            nb_erb: cfg.nb_erb,
            nb_df: cfg.nb_df,
            df_order: cfg.df_order,
            alpha: cfg.alpha,
            min_db_thresh: -10.0,
            max_db_erb_thresh: 30.0,
            max_db_df_thresh: 20.0,
            post_filter: beta > 0.0,
            post_filter_beta: beta,
            atten_lim,
            hard_zero_mask,
            spec_buf: vec![Complex32::default(); n_freqs],
            cplx_buf: vec![Complex32::default(); cfg.nb_df],
            m_zeros: vec![0.0_f32; cfg.nb_erb],
            rolling_spec_buf_y,
            rolling_spec_buf_x,
            skip_counter: 0,
            delay_samples: cfg.hop_size,
            label,
        };
        this.reset()?;
        Ok(this)
    }
}

fn apply_stages(
    lsnr: f32,
    min_db_thresh: f32,
    max_db_erb_thresh: f32,
    max_db_df_thresh: f32,
) -> (bool, bool, bool) {
    if lsnr < min_db_thresh {
        (false, true, false)
    } else if lsnr > max_db_erb_thresh {
        (false, false, false)
    } else if lsnr > max_db_df_thresh {
        (true, false, false)
    } else {
        (true, false, true)
    }
}

impl VoiceDenoiser for DeepFilterOrtDenoiser {
    fn process_frame(
        &mut self,
        input: &[f32; FRAME_LEN],
        output: &mut [f32; FRAME_LEN],
    ) -> Result<(), DenoiserError> {
        if input.iter().any(|s| !s.is_finite()) {
            output.fill(0.0);
            return Err(DenoiserError::Process);
        }
        let mut recycled_y = self
            .rolling_spec_buf_y
            .pop_front()
            .ok_or(DenoiserError::Process)?;
        let mut recycled_x = self
            .rolling_spec_buf_x
            .pop_front()
            .ok_or(DenoiserError::Process)?;
        self.df_state.analysis(input, &mut self.spec_buf);
        recycled_y.copy_from_slice(&self.spec_buf);
        recycled_x.copy_from_slice(&self.spec_buf);
        self.rolling_spec_buf_y.push_back(recycled_y);
        self.rolling_spec_buf_x.push_back(recycled_x);
        if self.atten_lim == Some(1.0) {
            output.copy_from_slice(input);
            return Ok(());
        }
        {
            let (_, erb_dst) = self
                .feat_erb
                .try_extract_tensor_mut::<f32>()
                .map_err(|_| DenoiserError::Process)?;
            self.df_state.feat_erb(&self.spec_buf, self.alpha, erb_dst);
        }
        self.df_state
            .feat_cplx(&self.spec_buf[..self.nb_df], self.alpha, &mut self.cplx_buf);
        {
            let (_, spec_dst) = self
                .feat_spec
                .try_extract_tensor_mut::<f32>()
                .map_err(|_| DenoiserError::Process)?;
            for (i, c) in self.cplx_buf.iter().enumerate() {
                spec_dst[i] = c.re;
                spec_dst[self.nb_df + i] = c.im;
            }
        }
        {
            let _ = self
                .enc
                .run_binding(&self.enc_bindings[self.enc_parity])
                .map_err(|_| DenoiserError::Process)?;
            self.enc_parity ^= 1;
        }
        let lsnr = {
            let (_, lsnr_slice) = self
                .lsnr_out
                .try_extract_tensor::<f32>()
                .map_err(|_| DenoiserError::Process)?;
            *lsnr_slice.first().ok_or(DenoiserError::Process)?
        };
        let (apply_gains, apply_gain_zeros, apply_df) = apply_stages(
            lsnr,
            self.min_db_thresh,
            self.max_db_erb_thresh,
            self.max_db_df_thresh,
        );
        if apply_gains {
            {
                let _ = self
                    .erb_dec
                    .run_binding(&self.erb_bindings[self.erb_parity])
                    .map_err(|_| DenoiserError::Process)?;
                self.erb_parity ^= 1;
            }
            let (_, m_slice) = self
                .m_out
                .try_extract_tensor::<f32>()
                .map_err(|_| DenoiserError::Process)?;
            if m_slice.len() != self.nb_erb {
                return Err(DenoiserError::Process);
            }
            let target_y = self
                .rolling_spec_buf_y
                .get_mut(self.df_order - 1)
                .ok_or(DenoiserError::Process)?;
            self.df_state.apply_mask(target_y, m_slice);
            self.skip_counter = 0;
        } else if apply_gain_zeros {
            let target_y = self
                .rolling_spec_buf_y
                .get_mut(self.df_order - 1)
                .ok_or(DenoiserError::Process)?;
            self.df_state.apply_mask(target_y, &self.m_zeros);
            self.skip_counter = 0;
        } else {
            self.skip_counter += 1;
        }
        let latest_y = self
            .rolling_spec_buf_y
            .get(self.df_order - 1)
            .ok_or(DenoiserError::Process)?;
        self.spec_buf.copy_from_slice(latest_y);
        if apply_df {
            {
                let _ = self
                    .df_dec
                    .run_binding(&self.df_bindings[self.df_parity])
                    .map_err(|_| DenoiserError::Process)?;
                self.df_parity ^= 1;
            }
            let (_, coefs) = self
                .coefs_out
                .try_extract_tensor::<f32>()
                .map_err(|_| DenoiserError::Process)?;
            let expected = self.nb_df * self.df_order * 2;
            if coefs.len() != expected {
                return Err(DenoiserError::Process);
            }
            for bin in &mut self.spec_buf[..self.nb_df] {
                *bin = Complex32::default();
            }
            for (k, s_frame) in self.rolling_spec_buf_x.iter().enumerate() {
                for f in 0..self.nb_df {
                    let base = (f * self.df_order + k) * 2;
                    let c = Complex32::new(coefs[base], coefs[base + 1]);
                    self.spec_buf[f] += s_frame[f] * c;
                }
            }
        }
        let spec_noisy = self
            .rolling_spec_buf_x
            .get(self.df_order - 1)
            .ok_or(DenoiserError::Process)?;
        if apply_gains && self.post_filter {
            df::post_filter(spec_noisy, &mut self.spec_buf, self.post_filter_beta);
        }
        let eff_lim = if apply_gain_zeros && self.hard_zero_mask {
            COMFORT_DRY_MIX
        } else {
            self.atten_lim
                .unwrap_or(COMFORT_DRY_MIX)
                .max(COMFORT_DRY_MIX)
        };
        let lim_sq = eff_lim * eff_lim;
        for (e, n) in self.spec_buf.iter_mut().zip(spec_noisy.iter()) {
            let e_sq = e.re * e.re + e.im * e.im;
            let n_sq = n.re * n.re + n.im * n.im;
            if n_sq > 1e-16 && e_sq < n_sq * lim_sq {
                *e = *n * eff_lim;
            }
        }
        self.df_state.synthesis(&mut self.spec_buf, output);
        if output.iter().any(|s| !s.is_finite()) {
            output.fill(0.0);
            return Err(DenoiserError::Process);
        }
        Ok(())
    }

    fn set_strength(&mut self, strength: f32) {
        if !strength.is_finite() {
            return;
        }
        let (atten_lim, beta, hard_zero_mask) = map_df_strength(strength);
        self.atten_lim = atten_lim;
        self.hard_zero_mask = hard_zero_mask;
        self.post_filter_beta = beta;
        self.post_filter = beta > 0.0;
    }

    fn reset(&mut self) -> Result<(), DenoiserError> {
        zero_state_pair(&mut self.enc_states)?;
        zero_state_pair(&mut self.erb_states)?;
        zero_state_pair(&mut self.df_states)?;
        self.enc_parity = 0;
        self.erb_parity = 0;
        self.df_parity = 0;
        if let Ok((_, d)) = self.feat_erb.try_extract_tensor_mut::<f32>() {
            d.fill(0.0);
        }
        if let Ok((_, d)) = self.feat_spec.try_extract_tensor_mut::<f32>() {
            d.fill(0.0);
        }
        self.df_state.reset();
        self.df_state.init_norm_states(self.nb_df);
        self.spec_buf.fill(Complex32::default());
        self.cplx_buf.fill(Complex32::default());
        for frame in &mut self.rolling_spec_buf_y {
            frame.fill(Complex32::default());
        }
        for frame in &mut self.rolling_spec_buf_x {
            frame.fill(Complex32::default());
        }
        self.skip_counter = 0;
        Ok(())
    }

    fn algorithmic_delay_samples(&self) -> usize {
        self.delay_samples
    }

    fn name(&self) -> &'static str {
        self.label
    }
}
