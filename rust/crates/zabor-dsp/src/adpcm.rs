pub const ADPCM_HEADER_LEN: usize = 3;

const INDEX_TABLE: [i8; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

const STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

#[derive(Clone, Debug, Default)]
pub struct AdpcmEncoder {
    predictor: i32,
    step_index: i32,
}

impl AdpcmEncoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.predictor = 0;
        self.step_index = 0;
    }

    pub const fn encoded_len(samples: usize) -> usize {
        ADPCM_HEADER_LEN + samples.saturating_sub(1).div_ceil(2)
    }

    pub fn encode_block(&mut self, pcm: &[f32], out: &mut [u8]) -> Option<usize> {
        if pcm.is_empty() {
            return None;
        }
        let needed = Self::encoded_len(pcm.len());
        if out.len() < needed {
            return None;
        }
        let first = float_to_i16(pcm[0]);
        self.predictor = i32::from(first);
        let init_pred = first;
        let init_idx = self.step_index.clamp(0, 88) as u8;
        out[0..2].copy_from_slice(&init_pred.to_le_bytes());
        out[2] = init_idx;

        let mut byte_pos = ADPCM_HEADER_LEN;
        let mut low_nibble = true;
        let mut cur_byte = 0u8;
        for &sample_f in &pcm[1..] {
            let target = i32::from(float_to_i16(sample_f));
            let step = STEP_TABLE[self.step_index as usize];
            let mut diff = target - self.predictor;
            let mut code = 0u8;
            if diff < 0 {
                code = 8;
                diff = -diff;
            }
            let mut delta = step >> 3;
            if diff >= step {
                code |= 4;
                diff -= step;
                delta += step;
            }
            if diff >= (step >> 1) {
                code |= 2;
                diff -= step >> 1;
                delta += step >> 1;
            }
            if diff >= (step >> 2) {
                code |= 1;
                delta += step >> 2;
            }
            if (code & 8) != 0 {
                self.predictor -= delta;
            } else {
                self.predictor += delta;
            }
            self.predictor = self.predictor.clamp(-32768, 32767);
            self.step_index = (self.step_index + i32::from(INDEX_TABLE[code as usize])).clamp(0, 88);
            if low_nibble {
                cur_byte = code & 0x0f;
                low_nibble = false;
            } else {
                cur_byte |= (code & 0x0f) << 4;
                out[byte_pos] = cur_byte;
                byte_pos += 1;
                low_nibble = true;
            }
        }
        if !low_nibble {
            out[byte_pos] = cur_byte;
        }
        Some(needed)
    }
}

pub fn decode_adpcm_block(payload: &[u8], expected_samples: usize, out: &mut [f32]) -> Option<usize> {
    if expected_samples == 0 || out.len() < expected_samples {
        return None;
    }
    let needed = AdpcmEncoder::encoded_len(expected_samples);
    if payload.len() < needed {
        return None;
    }
    let mut predictor = i32::from(i16::from_le_bytes([payload[0], payload[1]]));
    let mut step_index = i32::from(payload[2]).clamp(0, 88);
    out[0] = predictor as f32 / 32768.0;
    let mut byte_pos = ADPCM_HEADER_LEN;
    let mut low_nibble = true;
    for dst in &mut out[1..expected_samples] {
        let code = if low_nibble {
            low_nibble = false;
            payload[byte_pos] & 0x0f
        } else {
            let hi = (payload[byte_pos] >> 4) & 0x0f;
            byte_pos += 1;
            low_nibble = true;
            hi
        };
        let step = STEP_TABLE[step_index as usize];
        let mut delta = step >> 3;
        if (code & 4) != 0 {
            delta += step;
        }
        if (code & 2) != 0 {
            delta += step >> 1;
        }
        if (code & 1) != 0 {
            delta += step >> 2;
        }
        if (code & 8) != 0 {
            predictor -= delta;
        } else {
            predictor += delta;
        }
        predictor = predictor.clamp(-32768, 32767);
        step_index = (step_index + i32::from(INDEX_TABLE[code as usize])).clamp(0, 88);
        *dst = predictor as f32 / 32768.0;
    }
    Some(expected_samples)
}

fn float_to_i16(sample: f32) -> i16 {
    if !sample.is_finite() {
        return 0;
    }
    (sample.clamp(-1.0, 1.0) * 32767.0).round() as i16
}
