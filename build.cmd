@echo off
set RUSTUP_HOME=H:\code\16spam\reveng\_tools\rustup
set CARGO_HOME=H:\code\16spam\reveng\_tools\cargo
set TEMP=H:\code\16spam\reveng\_tools\tmp
set TMP=H:\code\16spam\reveng\_tools\tmp
if not exist "%TEMP%" mkdir "%TEMP%"
set PATH=%RUSTUP_HOME%\toolchains\1.100.0-x86_64-pc-windows-msvc\bin;%PATH%
call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul
cargo %*
