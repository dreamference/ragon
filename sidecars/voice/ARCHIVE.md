# Voice files for the Windows node archive

Run `sidecars/voice/build.ps1` with an empty stage, a separate build directory, the x64 vcpkg root and the release copy of the multilingual Whisper small model. Clients request this model as `Systran/faster-whisper-small`. The script checks the model before building and checks the staged copy. The release builder (`.github/workflows/windows-sidecars.yml` with `scripts/windows_sidecars.py`) combines these files with the other services before running `ragon-node-package pack`. The shared supervisor supplies `bin/sidecars/policy.json`.

| Source in the voice stage | Path in the signed archive | Contents |
| --- | --- | --- |
| `bin/sidecars/voice.json` | `bin/sidecars/voice.json` | Supervisor descriptor for the private HTTP endpoint on port 8100. |
| `bin/voice/ragon-voice.exe` | `bin/voice/ragon-voice.exe` | Native speech service. |
| `bin/voice/*.dll` | `bin/voice/`, retaining every filename | `whisper.dll`, `ggml.dll`, `ggml-base.dll`, `ggml-cpu.dll`, `ggml-vulkan.dll`, FFmpeg 8.0.1 avformat (ABI 62), avcodec (62), avutil (60) and swresample (6), their app-local dependencies, and the MSVC/OpenMP redistributables selected by the build. Include both inference backends. |
| `models/ggml-small.bin` | `models/ggml-small.bin` | 487,601,967 bytes. SHA-256 `1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b`. Installed once into the supervisor's model store. |
| `licenses/voice/*` | `notices/voice/`, retaining every filename | Whisper, model, header and dependency notices from the same build. |

To see the exact DLL list for a release, run `Get-ChildItem -LiteralPath "$VoiceStage/bin/voice" -Filter '*.dll' -File | Sort-Object Name | Select-Object -ExpandProperty Name` in PowerShell. The packer records the name, size and digest of each actual file in the release manifest.

From a fresh combined assembly directory, add the voice files alongside the other services. The example uses PowerShell variables for the voice stage, combined assembly, version and output zip. The assembly's `bin/sidecars`, `models` and `notices` directories already exist.

```powershell
$ErrorActionPreference = 'Stop'
Copy-Item -LiteralPath "$VoiceStage/bin/voice" -Destination "$Assembly/bin" -Recurse
Copy-Item -LiteralPath "$VoiceStage/bin/sidecars/voice.json" -Destination "$Assembly/bin/sidecars"
Copy-Item -LiteralPath "$VoiceStage/models/ggml-small.bin" -Destination "$Assembly/models"
Copy-Item -LiteralPath "$VoiceStage/licenses/voice" -Destination "$Assembly/notices" -Recurse
ragon-node-package pack --version $Version --target windows-x86_64 --bin "$Assembly/bin" --models "$Assembly/models" --notices "$Assembly/notices" --out $Zip
if ($LASTEXITCODE -ne 0) { throw 'Sidecar archive packaging failed' }
```

The release job lists the resulting zip in its signed SHA256SUMS. The Windows runtime proof uses the installed binary and model with the node offline.

## Linux admission drill

With the voice descriptor and shared framework integrated, run `cargo test --manifest-path sidecars/voice/checks/Cargo.toml --test admission`. The drill loads the production policy and voice descriptor. A controlled process, clock and memory samples exercise the two memory tiers, a restart above the host-memory share and the shed order without putting the test host under pressure. The end-to-end GPU admission drill also needs the supervisor to grant or deny the declared reserve and pass its placement decision to the process. The hardware run then measures Vulkan speed and word-error rate.
