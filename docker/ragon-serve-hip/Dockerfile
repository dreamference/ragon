# ragon-serve's image for AMD Strix Halo on Linux (gfx1151, HIP): the model server Ragon runs for
# qwen3.8-27b-nvfp4-dflash2 (engine `ragon`), linux/amd64.
#
# Built by `scripts/build_ragon_serve_image.sh --platform hip`, which builds the Release binary from
# the pinned ragon-engine commit first (cmake Release with Ninja, TheRock's clang, --offload-arch
# gfx1151, paths mapped away) and stages it here with the TheRock runtime libraries it loads, in
# TheRock's own layout under /opt/rocm/lib (their RUNPATHs are $ORIGIN-relative, so the layout is
# kept). Nothing comes from the host but the amdgpu kernel driver, through `--device /dev/kfd
# --device /dev/dri` at `docker run`.
#
# The TheRock set includes the server's linked libraries: HIP (libamdhip64), the HSA runtime,
# Comgr (which links TheRock's LLVM and clang libraries: 214 MB of the image), rocprofiler-register,
# rocm_kpack, and TheRock's private system libraries (rocm_sysdeps: zstd, zlib, libelf, libdrm,
# libdrm_amdgpu, libnuma, liblzma, bzip2). ROCr also opens AQLprofile with dlopen.
# libdrm_amdgpu's marketing-name table (amdgpu.ids) is copied beside it; without it the runtime only
# warns. Their licences are in /usr/share/doc/ragon-serve-hip.
#
# An engine with vision links libpng, libwebp and libjpeg-turbo (image input), so the image carries
# libpng16-16t64, libwebpdecoder3 and libjpeg-turbo8. The HIP build has no proxygen (its HTTP front is
# built in), so it needs none of the GB10 image's proxygen libraries. XGrammar is linked statically.
#
# python3 is here for the model gate, which runs its stdlib-only proxy in the engine's image
# (ModelGate.run_command), as in docker/ragon-serve/Dockerfile.

# ubuntu:24.04, pinned by digest.
ARG UBUNTU_BASE=ubuntu@sha256:168a88cc61bdd95c8f871e3903d4e0a525e340c2b28a70dadd6d1503ecc7c391
FROM ${UBUNTU_BASE}

ARG ENGINE_COMMIT
ARG BINARY_SHA256
ARG CREATED

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        cmake \
        libwebp7 \
        libicu74 \
        libjpeg-turbo8 \
        libpcre2-8-0 \
        libpng16-16t64 \
        libwebpdecoder3 \
        python3 \
        zlib1g \
    && groupadd -f -r render \
    && groupadd -f -r video \
    && rm -rf /var/lib/apt/lists/*

COPY rocm/ /opt/rocm/
COPY licenses/ /usr/share/doc/ragon-serve-hip/
COPY build/ /opt/ragon/build/
COPY ragon-run ragon-serve /usr/local/bin/
ENV LD_LIBRARY_PATH=/opt/rocm/lib

LABEL org.opencontainers.image.title="ragon-serve-hip" \
      org.opencontainers.image.description="ragon-engine's HTTP server for Qwen3.8-27B NVFP4 with the DFlash2 drafter on AMD Strix Halo (HIP, gfx1151) (Ragon)" \
      org.opencontainers.image.source="https://github.com/dreamference/ragon" \
      org.opencontainers.image.vendor="Dreamference" \
      org.opencontainers.image.revision="${ENGINE_COMMIT}" \
      org.opencontainers.image.created="${CREATED}" \
      ai.dreamference.ragon-engine.commit="${ENGINE_COMMIT}" \
      ai.dreamference.ragon-serve.sha256="${BINARY_SHA256}"

# No entry point: the launch names the program (`ragon-serve ...` after the image), and the model
# gate names `python3`, as in docker/ragon-serve/Dockerfile.
CMD ["ragon-serve"]
