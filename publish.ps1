# Builds Pounce and puts the one file people get in publish\Pounce Setup.exe: the installer. It installs itself as
# Pounce.exe in %LOCALAPPDATA%\Programs\Pounce (no admin); self-contained, nothing else to ship.
$ErrorActionPreference = 'Stop'
# The exe carries source paths (for panic messages): map this PC's folders away so no user name ships in it.
# CARGO_ENCODED_RUSTFLAGS (0x1f between flags) because RUSTFLAGS splits on spaces, which user folders can have.
# The more specific mapping comes last: rustc lets the last match win.
$env:CARGO_ENCODED_RUSTFLAGS = "--remap-path-prefix=$env:USERPROFILE=~" + [char]0x1f + "--remap-path-prefix=$PSScriptRoot=pounce"
$target = "$PSScriptRoot\app\target\publish" # its own folder: these flags would rebuild the everyday one each time
cargo build --release --manifest-path "$PSScriptRoot\app\Cargo.toml" --target-dir $target
if ($LASTEXITCODE -ne 0) { throw "cargo build failed: nothing published" } # Stop doesn't catch a native exit code
Remove-Item Env:\CARGO_ENCODED_RUSTFLAGS
New-Item -ItemType Directory -Force "$PSScriptRoot\publish" | Out-Null
Remove-Item "$PSScriptRoot\publish\*" -Force # only the installer goes out
Copy-Item "$target\release\pounce.exe" "$PSScriptRoot\publish\Pounce Setup.exe" -Force
if (Select-String -Path "$PSScriptRoot\publish\Pounce Setup.exe" -Pattern $env:USERNAME -SimpleMatch -Quiet) {
    throw "your user name is still in the exe: not publishing it"
}
& "$PSScriptRoot\publish\Pounce Setup.exe" --selftest | Out-Host
if ($LASTEXITCODE -ne 0) { throw "self-test: $LASTEXITCODE failed" }
Write-Host "publish\Pounce Setup.exe ready"
