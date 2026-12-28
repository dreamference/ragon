// Exercise the same tile writer and word reader that the native retile and GEMM kernels use.
#include "expert_tile.hpp"

#include <algorithm>
#include <array>
#include <cassert>
#include <cstdint>
#include <cstring>

int main() {
  // Golden code assignments in increasing E2M1 magnitude, independent of the codec.
  constexpr unsigned codes[2][8] = {{0, 0, 0, 0, 1, 1, 1, 1}, {0, 0, 1, 1, 1, 2, 2, 3}};
  constexpr unsigned magnitudes[2][4] = {{0, 5, 0, 0}, {0, 3, 5, 7}};
  for (int bits : {2, 3, 4}) {
    const int size = 256 * bits + 128;
    assert(advisor_packing::tile_bytes(bits) == size);
    alignas(16) std::array<std::uint8_t, 2 * 1152 + 16> actual;
    actual.fill(0xDB);
    auto expected = actual;
    for (int t = 0; t < 2; ++t) {
      auto* tile = actual.data() + t * size;
      auto* golden = expected.data() + t * size;
      std::fill(golden, golden + size, 0);
      for (int word = 0; word < 256; ++word) {
        std::uint32_t input = 0, decoded = 0;
        for (int i = 0; i < 8; ++i) {
          const unsigned nibble = (7 * word + 5 * i + t) % 16;
          input |= nibble << (4 * i);
          const unsigned sign = nibble >> 3;
          const unsigned level = bits == 4 ? nibble : codes[bits - 2][nibble & 7];
          const unsigned code = bits == 4 ? nibble : (sign << (bits - 1)) | level;
          const unsigned result = bits == 4 ? nibble : (sign << 3) | magnitudes[bits - 2][level];
          decoded |= result << (4 * i);
          for (int bit = 0; bit < bits; ++bit) {
            const int pos = (8 * word + i) * bits + bit;
            golden[pos / 8] |= ((code >> bit) & 1) << (pos % 8);
          }
        }
        advisor_packing::store_word(tile, word, bits, input);
        if (bits < 4) assert(advisor_packing::load_word(tile, word, bits) == decoded);
      }
      for (int i = 0; i < 32; ++i) {
        const std::uint32_t scales = 0x7e132741u * (i + t + 1);
        advisor_packing::store_word(tile, 256 + i, bits, scales);
        std::memcpy(golden + 256 * bits + 4 * i, &scales, sizeof(scales));
      }
    }
    assert(actual == expected);  // adjacent tiles, original scale bytes and trailing canary
  }
}
