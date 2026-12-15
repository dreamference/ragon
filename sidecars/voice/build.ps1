# Stage the voice slice of the signed node-sidecars archive on the Windows build worker.
[CmdletBinding()]
param(
    [string]$ModelFile,
    [Parameter(Mandatory)][string]$Stage,
    [Parameter(Mandatory)][string]$VcpkgRoot,
    [Parameter(Mandatory)][string]$Build
)
$ErrorActionPreference = 'Stop'
function Invoke-CMake([string[]]$Arguments) {
    & cmake @Arguments
    if ($LASTEXITCODE -ne 0) { throw "CMake failed ($LASTEXITCODE)" }
}
$Build = [IO.Path]::GetFullPath($Build)
$Stage = [IO.Path]::GetFullPath($Stage)
if ($Build -eq $Stage) { throw 'Build and stage directories must be distinct' }
foreach ($dir in @($Build, $Stage)) {
    if ((Test-Path -LiteralPath $dir) -and (Get-ChildItem -LiteralPath $dir -Force)) {
        throw "Use an empty directory for $dir"
    }
}
if (-not $ModelFile) {
    New-Item -ItemType Directory -Force $Build | Out-Null
    $ModelFile = Join-Path $Build 'ggml-small.bin'
    $revision = 'c521a4b02f422512d734391fdf08bb08c0862f68'
    $url = "https://huggingface.co/ggerganov/whisper.cpp/resolve/$revision/ggml-small.bin"
    Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $ModelFile
}
$hash = '1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b'
if ((Get-Item -LiteralPath $ModelFile).Length -ne 487601967 -or
    (Get-FileHash -LiteralPath $ModelFile -Algorithm SHA256).Hash -ne $hash) {
    throw 'The supplied file does not match the pinned multilingual Whisper small model'
}
$toolchain = Join-Path $VcpkgRoot 'scripts/buildsystems/vcpkg.cmake'
Invoke-CMake @('-S', $PSScriptRoot, '-B', $Build, '-A', 'x64',
    "-DCMAKE_TOOLCHAIN_FILE=$toolchain", '-DVCPKG_TARGET_TRIPLET=x64-windows',
    '-DVCPKG_APPLOCAL_DEPS=ON', '-DVOICE_VULKAN=ON')
Invoke-CMake @('--build', $Build, '--config', 'Release', '--target', 'ragon-voice', '--parallel', '8')

$bin = Join-Path $Stage 'bin/voice'
$descriptors = Join-Path $Stage 'bin/sidecars'
$models = Join-Path $Stage 'models'
$notices = Join-Path $Stage 'licenses/voice'
New-Item -ItemType Directory -Force $bin, $descriptors, $models, $notices | Out-Null
$out = Join-Path $Build 'bin/Release'
foreach ($file in @('ragon-voice.exe', 'ggml.dll', 'ggml-base.dll', 'ggml-cpu.dll',
                     'ggml-vulkan.dll', 'whisper.dll')) {
    if (-not (Test-Path -LiteralPath (Join-Path $out $file))) { throw "Missing $file" }
}
Copy-Item -LiteralPath (Join-Path $out 'ragon-voice.exe') -Destination $bin
Get-ChildItem -LiteralPath $out -Filter '*.dll' | Copy-Item -Destination $bin
Invoke-CMake @('--install', $Build, '--config', 'Release', '--component', 'voice-crt', '--prefix', $Stage)
Copy-Item -LiteralPath (Join-Path $PSScriptRoot '../../ragon-rs/supervisor/sidecars/voice.json') -Destination $descriptors
Copy-Item -LiteralPath $ModelFile -Destination (Join-Path $models 'ggml-small.bin')
if ((Get-FileHash (Join-Path $models 'ggml-small.bin')).Hash -ne $hash) { throw 'Staged model failed verification' }

$upstream = Join-Path $Build '_deps/whisper_src-src'
Copy-Item -LiteralPath (Join-Path $upstream 'LICENSE') -Destination (Join-Path $notices 'whisper-cpp.txt')
# The headers carry their own upstream attribution and license notices.
foreach ($file in @('examples/server/httplib.h', 'examples/json.hpp')) {
    Copy-Item -LiteralPath (Join-Path $upstream $file) -Destination $notices
}
$licenses = Get-ChildItem -Path (Join-Path $Build 'vcpkg_installed/x64-windows/share/*/copyright')
if (-not ($licenses | Where-Object { $_.Directory.Name -eq 'ffmpeg' })) { throw 'Missing FFmpeg notices' }
foreach ($license in $licenses) {
    Copy-Item -LiteralPath $license.FullName -Destination (Join-Path $notices ($license.Directory.Name + '.txt'))
}
$modelLicense = Join-Path $notices 'whisper-model.txt'
Invoke-WebRequest -UseBasicParsing -Uri 'https://raw.githubusercontent.com/openai/whisper/31243bad24cc746f07d4c8bfdd2d974872cb1803/LICENSE' -OutFile $modelLicense
if ((Get-FileHash $modelLicense).Hash -ne 'b5d65a59060e68c4ff940e1eddfa6f94b2d68fdf58ed7f4dd57721c997e35e9d') {
    throw 'Model license failed verification'
}
Write-Output "Voice binaries, model and licenses staged in $Stage"
