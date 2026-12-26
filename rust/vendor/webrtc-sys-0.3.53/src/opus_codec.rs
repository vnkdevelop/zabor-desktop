use crate::impl_thread_safety;

#[cxx::bridge(namespace = "livekit_ffi")]
pub mod ffi {
    unsafe extern "C++" {
        include!("livekit/opus_codec.h");

        type OpusUllEncoder;
        type OpusUllDecoder;

        fn new_opus_ull_encoder(
            sample_rate: i32,
            channels: i32,
            bitrate: i32,
        ) -> UniquePtr<OpusUllEncoder>;
        fn is_valid(self: &OpusUllEncoder) -> bool;
        fn set_bitrate(self: Pin<&mut OpusUllEncoder>, bitrate: i32) -> i32;
        fn reset(self: Pin<&mut OpusUllEncoder>) -> i32;
        fn encode_float(self: &OpusUllEncoder, pcm: &[f32], frame_size: i32, out: &mut [u8]) -> i32;

        fn new_opus_ull_decoder(sample_rate: i32, channels: i32) -> UniquePtr<OpusUllDecoder>;
        fn is_valid(self: &OpusUllDecoder) -> bool;
        fn reset(self: Pin<&mut OpusUllDecoder>) -> i32;
        fn decode_float(
            self: &OpusUllDecoder,
            payload: &[u8],
            out: &mut [f32],
            frame_size: i32,
        ) -> i32;
        fn decode_plc_float(self: &OpusUllDecoder, out: &mut [f32], frame_size: i32) -> i32;
    }
}

impl_thread_safety!(ffi::OpusUllEncoder, Send);
impl_thread_safety!(ffi::OpusUllDecoder, Send);

pub struct OpusEncoder {
    inner: cxx::UniquePtr<ffi::OpusUllEncoder>,
}

impl OpusEncoder {
    pub fn new(sample_rate: i32, channels: i32, bitrate: i32) -> Option<Self> {
        let inner = ffi::new_opus_ull_encoder(sample_rate, channels, bitrate);
        if inner.is_null() || !inner.is_valid() {
            return None;
        }
        Some(Self { inner })
    }

    pub fn encode_float(&self, pcm: &[f32], frame_size: i32, out: &mut [u8]) -> i32 {
        self.inner.encode_float(pcm, frame_size, out)
    }
}

pub struct OpusDecoder {
    inner: cxx::UniquePtr<ffi::OpusUllDecoder>,
}

impl OpusDecoder {
    pub fn new(sample_rate: i32, channels: i32) -> Option<Self> {
        let inner = ffi::new_opus_ull_decoder(sample_rate, channels);
        if inner.is_null() || !inner.is_valid() {
            return None;
        }
        Some(Self { inner })
    }

    pub fn decode_float(&self, payload: &[u8], out: &mut [f32], frame_size: i32) -> i32 {
        self.inner.decode_float(payload, out, frame_size)
    }

    pub fn decode_plc_float(&self, out: &mut [f32], frame_size: i32) -> i32 {
        self.inner.decode_plc_float(out, frame_size)
    }
}
