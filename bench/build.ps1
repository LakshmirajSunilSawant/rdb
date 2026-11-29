# Builds the benchmark / fuzz harness. SQLite is compiled from source (bundled), which needs a
# 64-bit C compiler: e.g. `winget install BrechtSanders.WinLibs.POSIX.UCRT`.
$gcc = Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages" -Recurse -Filter x86_64-w64-mingw32-gcc.exe -ErrorAction SilentlyContinue | Select-Object -First 1
if ($gcc) { $env:CC_x86_64_pc_windows_gnu = $gcc.FullName; $env:PATH = "$($gcc.DirectoryName);$env:PATH" }
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo build --release @args
