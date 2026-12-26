#pragma once

#include <cstdint>
#include <memory>

#include "rust/cxx.h"

struct OpusEncoder;
struct OpusDecoder;

namespace livekit_ffi {

class OpusUllEncoder {
 public:
  OpusUllEncoder(int32_t sample_rate, int32_t channels, int32_t bitrate);
  ~OpusUllEncoder();

  bool is_valid() const;
  int32_t set_bitrate(int32_t bitrate);
  int32_t reset();
  int32_t encode_float(rust::Slice<const float> pcm,
                       int32_t frame_size,
                       rust::Slice<uint8_t> out) const;

 private:
  OpusEncoder* encoder_ = nullptr;
  int32_t channels_ = 1;
};

class OpusUllDecoder {
 public:
  OpusUllDecoder(int32_t sample_rate, int32_t channels);
  ~OpusUllDecoder();

  bool is_valid() const;
  int32_t reset();
  int32_t decode_float(rust::Slice<const uint8_t> payload,
                       rust::Slice<float> out,
                       int32_t frame_size) const;
  int32_t decode_plc_float(rust::Slice<float> out, int32_t frame_size) const;

 private:
  OpusDecoder* decoder_ = nullptr;
  int32_t channels_ = 1;
};

std::unique_ptr<OpusUllEncoder> new_opus_ull_encoder(int32_t sample_rate,
                                                     int32_t channels,
                                                     int32_t bitrate);

std::unique_ptr<OpusUllDecoder> new_opus_ull_decoder(int32_t sample_rate,
                                                     int32_t channels);

}
