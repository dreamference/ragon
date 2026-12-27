// Write the output of the patched expert kernels on fixed inputs, for a byte comparison between two builds.
// Usage: advisor-kernel-check ROUND_BITS OUT. The stock kernels get routed weights already rounded to ROUND_BITS; the
// study build of that width gets the same weights unrounded and rounds them while packing. Equal inputs to the tensor cores
// must give equal bytes: one differing byte is a packing or kernel fault, never a quality loss.
#include <cstdio>
#include <cstdlib>
#include <random>
#include <stdexcept>
#include <string>
#include <vector>

#include "core/glm53/expert_tile.hpp"
#include "core/glm53/moe.cuh"
#include "gpu_test.hpp"

using namespace ragon::test;
namespace g = ragon::kernels::glm53;

namespace {

constexpr int kRows = 140;     // more than one pass of 32 rows, and a last group that is not full
constexpr uint8_t kUnit = 56;  // E4M3 one; the weight scales below span 2^-2 to 2^2 around it

std::vector<uint8_t> random_bytes(std::mt19937& rng, size_t n, int low, int high) {
  std::vector<uint8_t> v(n);
  for (auto& b : v) b = static_cast<uint8_t>(low + rng() % (high - low + 1));
  return v;
}

void append(std::FILE* out, const void* device, size_t n) {
  std::vector<uint8_t> host(n);
  d2h(host.data(), device, n);
  if (const char* e = sync_error()) throw std::runtime_error(e);
  if (std::fwrite(host.data(), 1, n, out) != n) throw std::runtime_error("short write");
}

// One expert of `width` on kRows token rows: the down projection's input codes and scales, then the output rows.
void run(int width, int round_bits, std::FILE* out) {
  std::mt19937 rng(width);
  const size_t projection = g::expert_tiled_bytes(width, g::kMoeHidden);
  auto* store = static_cast<uint8_t*>(alloc_bytes(3 * projection));
  if (!store) throw std::runtime_error("no device memory");
  for (int p = 0; p < 3; ++p) {
    const int N = p < 2 ? width : g::kMoeHidden, K = p < 2 ? g::kMoeHidden : width;
    auto values = random_bytes(rng, static_cast<size_t>(N) * K / 2, 0, 255);
    if (ADVISOR_STUDY_BITS == 4 && round_bits < 4 && width == g::kExpertWidth) {
      const auto rounded = [&](unsigned v) {
        return advisor_packing::decode(advisor_packing::encode(v, round_bits), round_bits);
      };
      for (auto& v : values) v = static_cast<uint8_t>(rounded(v & 15) | rounded(v >> 4) << 4);
    }
    const auto scales = random_bytes(rng, static_cast<size_t>(N) * K / 16, kUnit - 16, kUnit + 16);
    auto *v = upload(values), *s = upload(scales);
    g::retile_expert_nvfp4(v, s, store + p * projection, N, K, nullptr);
    if (const char* e = sync_error()) throw std::runtime_error(e);
    free_bytes(v), free_bytes(s);
  }
  auto** blocks = upload(std::vector<const uint8_t*>{store});
  // Outputs near one: a sum of 4,096 products of values up to 6, before the swiglu clamp at 10.
  auto* scale2 = upload(std::vector<float>{1.f / 512, 1.f / 512, 1.f / 512});
  const g::ExpertSet set{blocks, scale2, 1.f, 1.f, width};
  auto* xq = upload(random_bytes(rng, static_cast<size_t>(kRows) * g::kMoeHidden / 2, 0, 255));
  auto* xs = upload(random_bytes(rng, static_cast<size_t>(kRows) * g::kMoeHidden / 16, kUnit - 16, kUnit + 16));
  auto* plan = static_cast<int*>(alloc_bytes((g::kPlanRows + kRows) * sizeof(int)));
  const size_t codes = static_cast<size_t>(kRows) * width / 2, code_scales = codes / 8;
  const size_t rows = static_cast<size_t>(kRows) * g::kMoeHidden * sizeof(ragon::gpu::bf16);
  auto *q2 = static_cast<uint8_t*>(alloc_bytes(codes)), *sf2 = static_cast<uint8_t*>(alloc_bytes(code_scales));
  auto* y = static_cast<ragon::gpu::bf16*>(alloc_bytes(rows));
  if (!plan || !q2 || !sf2 || !y) throw std::runtime_error("no device memory");
  g::plan_dense(kRows, plan, nullptr);
  g::expert_gate_up(set, plan, 1, 1, xq, xs, q2, sf2, nullptr);
  g::expert_down(set, plan, 1, q2, sf2, y, nullptr);
  if (const char* e = sync_error()) throw std::runtime_error(e);
  append(out, q2, codes);
  append(out, sf2, code_scales);
  append(out, y, rows);
  for (void* d : {static_cast<void*>(store), static_cast<void*>(blocks), static_cast<void*>(scale2),
                  static_cast<void*>(xq), static_cast<void*>(xs), static_cast<void*>(plan), static_cast<void*>(q2),
                  static_cast<void*>(sf2), static_cast<void*>(y)})
    free_bytes(d);
}

}  // namespace

int main(int argc, char** argv) try {
  if (argc != 3) throw std::invalid_argument("usage: advisor-kernel-check ROUND_BITS OUT");
  const int round_bits = std::atoi(argv[1]);
  if (round_bits < 2 || round_bits > 4) throw std::invalid_argument("ROUND_BITS is 2, 3 or 4");
  std::FILE* out = std::fopen(argv[2], "wbx");
  if (!out) throw std::runtime_error("OUT exists or cannot be written");
  run(g::kExpertWidth, round_bits, out);  // routed experts: packed
  run(g::kDenseWidth, round_bits, out);   // the dense layers keep four bits in every build
  if (std::fclose(out) != 0) throw std::runtime_error("cannot finish OUT");
  return 0;
} catch (const std::exception& e) {
  std::fprintf(stderr, "advisor-kernel-check: %s\n", e.what());
  return 1;
}
