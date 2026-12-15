# The 0.9.11 Windows sidecar runner's hook after every job (failed and cancelled ones too): release
# the box's lock if CI holds it; a lock held by anything else is left alone.
$lock = "C:\ci-lock\box.lock"
$holder = Get-Content $lock -Raw -ErrorAction SilentlyContinue
if ($holder -like "ci *") { Remove-Item $lock -Force; Write-Host "box lock released" }
