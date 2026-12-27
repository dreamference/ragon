// Study-only layout of the 16 x 128 weight tile consumed by the advisor's tensor-core kernels.
#pragma once

#include <cstdint>

#ifdef __CUDACC__
#define TILE_INLINE __host__ __device__ __forceinline__
#else
#define TILE_INLINE inline
#endif

namespace advisor_packing {

constexpr int scale_bytes = 128;
constexpr int words_per_tile = 256;  // 8 E2M1 values per source word, 16 weights per scale.

TILE_INLINE constexpr int tile_bytes(int bits) { return words_per_tile * bits + scale_bytes; }

// Round the magnitude in the E2M1 value domain. Three bits keep {0, 1.5, 3, 6};
// two bits keep {0, 3}. Ties go to the smaller magnitude. Both preserve signed zeros.
TILE_INLINE unsigned encode(unsigned nibble, int bits) {
  const unsigned mag = nibble & 7;
  const unsigned sign = (nibble >> 3) << (bits - 1);
  if (bits == 2) return sign | (mag >= 4);
  return sign | (mag < 2 ? 0u : mag < 5 ? 1u : mag < 7 ? 2u : 3u);
}

TILE_INLINE unsigned decode(unsigned code, int bits) {
  const unsigned sign = (code >> (bits - 1)) << 3;
  if (bits == 2) return sign | ((code & 1) ? 5u : 0u);
  const unsigned mag = code & 3;
  return sign | (mag == 0 ? 0u : mag == 1 ? 3u : mag == 2 ? 5u : 7u);
}

// Each thread owns exactly bits bytes. Three-byte words can start at any byte boundary.
TILE_INLINE void store_word(std::uint8_t* tile, int word, int bits, std::uint32_t values) {
  if (word >= words_per_tile || bits == 4) {
    const int offset = word < words_per_tile ? 4 * word
        : words_per_tile * bits + 4 * (word - words_per_tile);
    *reinterpret_cast<std::uint32_t*>(tile + offset) = values;
    return;
  }
  std::uint32_t packed = 0;
  for (int i = 0; i < 8; ++i) {
    packed |= encode((values >> (4 * i)) & 15, bits) << (bits * i);
  }
  for (int byte = 0; byte < bits; ++byte) {
    tile[word * bits + byte] = static_cast<std::uint8_t>(packed >> (8 * byte));
  }
}

TILE_INLINE std::uint32_t load_word(const std::uint8_t* tile, int word, int bits) {
  std::uint32_t packed = 0;
  for (int byte = 0; byte < bits; ++byte) {
    packed |= std::uint32_t(tile[word * bits + byte]) << (8 * byte);
  }
  std::uint32_t values = 0;
  for (int i = 0; i < 8; ++i) {
    const unsigned code = (packed >> (bits * i)) & ((1u << bits) - 1);
    values |= decode(code, bits) << (4 * i);
  }
  return values;
}

}  // namespace advisor_packing
#undef TILE_INLINE
