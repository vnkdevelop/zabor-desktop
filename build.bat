@echo off
setlocal EnableExtensions
cd /d "%~dp0"
where node >nul 2>nul
if errorlevel 1 exit /b 1
node scripts/hybrid/standard-build.mjs %*
exit /b %errorlevel%
