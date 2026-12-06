# ragon-serve-hip: the TheRock files in the image and their licences

The image carries the TheRock (ROCm) runtime libraries `ragon-serve` loads, copied unmodified from the
TheRock dist directory the binary was built with (TheRock 7.14.1 for 0.9.10), in TheRock's layout under
`/opt/rocm/lib`. `scripts/build_ragon_serve_image.sh --platform hip` refuses to build an image that
stages a library this table does not name. Every one is open source and redistributable. The licence
texts of HIP, ROCr, AQLprofile, Comgr (with LLVM's), rocprofiler-register and rocm-core sit beside this file, with
TheRock's `NOTICES.txt`; the GPL-family and Apache texts are also in `/usr/share/common-licenses`.
TheRock's sources, including its private builds of the system libraries (`rocm_sysdeps`, renamed
`librocm_sysdeps_*` so they never clash with the distribution's), are public in the ROCm/TheRock
repository.

| File under /opt/rocm/lib | Project | Licence (SPDX) |
|---|---|---|
| libamdhip64.so.7 | HIP runtime (ROCm CLR) | MIT |
| libhsa-runtime64.so.1 | ROCr, the HSA runtime | NCSA |
| libhsa-amd-aqlprofile64.so | AQLprofile (loaded by ROCr) | MIT |
| libamd_comgr.so.3 | Comgr, the code object manager | Apache-2.0 WITH LLVM-exception |
| librocprofiler-register.so.0 | rocprofiler-register | MIT |
| librocm_kpack.so.0 | TheRock kpack (packed device code) | MIT |
| llvm/lib/libLLVM.so.23.0git | LLVM (AMD's fork, linked by Comgr) | Apache-2.0 WITH LLVM-exception |
| llvm/lib/libclang-cpp.so.23.0git | Clang (AMD's fork, linked by Comgr) | Apache-2.0 WITH LLVM-exception |
| rocm_sysdeps/lib/librocm_sysdeps_zstd.so.1 | Zstandard 1.5.7 | BSD-3-Clause OR GPL-2.0-only |
| rocm_sysdeps/lib/librocm_sysdeps_z.so.1 | zlib 1.3.2 | Zlib |
| rocm_sysdeps/lib/librocm_sysdeps_elf.so.1 | elfutils libelf | LGPL-3.0-or-later OR GPL-2.0-or-later |
| rocm_sysdeps/lib/librocm_sysdeps_drm.so.2 | libdrm | MIT |
| rocm_sysdeps/lib/librocm_sysdeps_drm_amdgpu.so.1 | libdrm (amdgpu) | MIT |
| rocm_sysdeps/share/libdrm/amdgpu.ids | libdrm (amdgpu marketing names) | MIT |
| rocm_sysdeps/lib/librocm_sysdeps_numa.so.1 | numactl libnuma | LGPL-2.1-only |
| rocm_sysdeps/lib/librocm_sysdeps_liblzma.so.5 | XZ Utils 5.8.1 liblzma | 0BSD |
| rocm_sysdeps/lib/librocm_sysdeps_bz2.so | bzip2 | bzip2-1.0.6 |

The LGPL libraries (libelf, libnuma) are shared libraries loaded by the HIP runtime and the HSA
runtime, unmodified; a user may replace them in `/opt/rocm/lib/rocm_sysdeps/lib`.

## Linked into ragon-serve

`ragon-serve` links XGrammar's C++ core statically for structured output (the release pinned in
ragon-engine's `scripts/build_xgrammar.sh`). Its licence texts sit in `xgrammar/` beside this file.

| Component | Project | Licence (SPDX) |
|---|---|---|
| XGrammar | mlc-ai/xgrammar | Apache-2.0 |
| dlpack (headers) | dmlc/dlpack | Apache-2.0 |
| picojson (header) | kazuho/picojson | BSD-2-Clause |
