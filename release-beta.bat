@echo off
setlocal EnableExtensions

set "PROJECT_DIR=%~dp0"
if not exist "%PROJECT_DIR%package.json" exit /b 1
cd /d "%PROJECT_DIR%"

if /i "%~1"=="--hybrid" (
    node scripts/hybrid/standard-release.mjs beta %*
    exit /b %errorlevel%
)

if /i "%~1"=="--local" (
    node scripts/hybrid/standard-build.mjs
    exit /b %errorlevel%
)

if /i "%~1"=="--legacy-local" (
    cd /d "%PROJECT_DIR%Legacy"
    node --disable-warning=MODULE_TYPELESS_PACKAGE_JSON scripts/release.mjs beta %*
    exit /b %errorlevel%
)

chcp 65001 >nul
echo Starting beta release.yml pipeline...
node scripts/hybrid/release-cli.mjs beta %*
exit /b %errorlevel%
