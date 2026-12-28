@echo off
setlocal EnableExtensions

set "PROJECT_DIR=%~dp0"
if not exist "%PROJECT_DIR%package.json" exit /b 1
cd /d "%PROJECT_DIR%"

if /i "%~1"=="--hybrid" (
    node scripts/hybrid/standard-release.mjs stable %*
    exit /b %errorlevel%
)

if /i "%~1"=="--local" (
    node scripts/hybrid/standard-build.mjs
    exit /b %errorlevel%
)

if /i "%~1"=="--legacy-local" (
    cd /d "%PROJECT_DIR%Legacy"
    node --disable-warning=MODULE_TYPELESS_PACKAGE_JSON scripts/release.mjs auto %*
    exit /b %errorlevel%
)

chcp 65001 >nul
echo Starting stable release.yml pipeline...
node scripts/hybrid/release-cli.mjs stable %*
exit /b %errorlevel%
