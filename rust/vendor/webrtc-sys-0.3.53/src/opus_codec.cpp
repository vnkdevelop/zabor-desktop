#include "livekit/opus_codec.h"

#include "opus.h"

namespace livekit_ffi {

OpusUllEncoder::OpusUllEncoder(int32_t sample_rate,
                               int32_t channels,
                               int32_t bitrate)
    : channels_(channels) {
  int err = OPUS_OK;
  encoder_ = opus_encoder_create(sample_rate, channels,
                                 OPUS_APPLICATION_RESTRICTED_LOWDELAY, &err);
  if (err != OPUS_OK || encoder_ == nullptr) {
    if (encoder_ != nullptr) {
      opus_encoder_destroy(encoder_);
      encoder_ = nullptr;
    }
    return;
  }
  opus_encoder_ctl(encoder_, OPUS_SET_BITRATE(bitrate));
  opus_encoder_ctl(encoder_, OPUS_SET_SIGNAL(OPUS_SIGNAL_VOICE));
  opus_encoder_ctl(encoder_, OPUS_SET_COMPLEXITY(5));
  opus_encoder_ctl(encoder_, OPUS_SET_INBAND_FEC(0));
  opus_encoder_ctl(encoder_, OPUS_SET_DTX(0));
}

OpusUllEncoder::~OpusUllEncoder() {
  if (encoder_ != nullptr) {
    opus_encoder_destroy(encoder_);
    encoder_ = nullptr;
  }
}

bool OpusUllEncoder::is_valid() const {
  return encoder_ != nullptr;
}

int32_t OpusUllEncoder::set_bitrate(int32_t bitrate) {
  if (encoder_ == nullptr) {
    return -1;
  }
  return opus_encoder_ctl(encoder_, OPUS_SET_BITRATE(bitrate));
}

int32_t OpusUllEncoder::reset() {
  if (encoder_ == nullptr) {
    return -1;
  }
  return opus_encoder_ctl(encoder_, OPUS_RESET_STATE);
}

int32_t OpusUllEncoder::encode_float(rust::Slice<const float> pcm,
                                     int32_t frame_size,
                                     rust::Slice<uint8_t> out) const {
  if (encoder_ == nullptr || frame_size <= 0 || out.empty()) {
    return -1;
  }
  const size_t required =
      static_cast<size_t>(frame_size) * static_cast<size_t>(channels_);
  if (pcm.size() < required) {
    return -1;
  }
  return opus_encode_float(encoder_, pcm.data(), frame_size, out.data(),
                           static_cast<opus_int32>(out.size()));
}

OpusUllDecoder::OpusUllDecoder(int32_t sample_rate, int32_t channels)
    : channels_(channels) {
  int err = OPUS_OK;
  decoder_ = opus_decoder_create(sample_rate, channels, &err);
  if (err != OPUS_OK || decoder_ == nullptr) {
    if (decoder_ != nullptr) {
      opus_decoder_destroy(decoder_);
      decoder_ = nullptr;
    }
  }
}

OpusUllDecoder::~OpusUllDecoder() {
  if (decoder_ != nullptr) {
    opus_decoder_destroy(decoder_);
    decoder_ = nullptr;
  }
}

bool OpusUllDecoder::is_valid() const {
  return decoder_ != nullptr;
}

int32_t OpusUllDecoder::reset() {
  if (decoder_ == nullptr) {
    return -1;
  }
  return opus_decoder_ctl(decoder_, OPUS_RESET_STATE);
}

int32_t OpusUllDecoder::decode_float(rust::Slice<const uint8_t> payload,
                                     rust::Slice<float> out,
                                     int32_t frame_size) const {
  if (decoder_ == nullptr || frame_size <= 0 || payload.empty()) {
    return -1;
  }
  const size_t required =
      static_cast<size_t>(frame_size) * static_cast<size_t>(channels_);
  if (out.size() < required) {
    return -1;
  }
  return opus_decode_float(decoder_, payload.data(),
                           static_cast<opus_int32>(payload.size()), out.data(),
                           frame_size, 0);
}

int32_t OpusUllDecoder::decode_plc_float(rust::Slice<float> out,
                                         int32_t frame_size) const {
  if (decoder_ == nullptr || frame_size <= 0) {
    return -1;
  }
  const size_t required =
      static_cast<size_t>(frame_size) * static_cast<size_t>(channels_);
  if (out.size() < required) {
    return -1;
  }
  return opus_decode_float(decoder_, nullptr, 0, out.data(), frame_size, 0);
}

std::unique_ptr<OpusUllEncoder> new_opus_ull_encoder(int32_t sample_rate,
                                                     int32_t channels,
                                                     int32_t bitrate) {
  return std::make_unique<OpusUllEncoder>(sample_rate, channels, bitrate);
}

std::unique_ptr<OpusUllDecoder> new_opus_ull_decoder(int32_t sample_rate,
                                                     int32_t channels) {
  return std::make_unique<OpusUllDecoder>(sample_rate, channels);
}

}
