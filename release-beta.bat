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

where git >nul 2>nul
if errorlevel 1 (
    echo ERROR: Git is required.
    exit /b 1
)

where gh >nul 2>nul
if errorlevel 1 (
    echo ERROR: GitHub CLI gh is required.
    exit /b 1
)

node -e "const fs=require('fs');const p=JSON.parse(fs.readFileSync('package.json','utf8'));const c=JSON.parse(fs.readFileSync('src-tauri/tauri.hybrid.conf.json','utf8'));if(!p.version.includes('-beta')){console.error('ERROR: package.json version must contain -beta for release-beta.bat');process.exit(1);}if(c.version!==p.version){c.version=p.version;fs.writeFileSync('src-tauri/tauri.hybrid.conf.json',JSON.stringify(c,null,2)+'\n');console.log('Synced tauri.hybrid.conf.json to '+p.version);}"
if errorlevel 1 exit /b 1

for /f "delims=" %%V in ('node -p "require('./package.json').version"') do set "APP_VERSION=%%V"
set "TAG=v%APP_VERSION%"

for /f "delims=" %%B in ('git rev-parse --abbrev-ref HEAD') do set "BRANCH=%%B"

git status --porcelain | findstr . >nul
if not errorlevel 1 (
    echo ERROR: Working tree has uncommitted changes. Commit your changes before running release-beta.bat.
    exit /b 1
)

echo Ensure backend deploy-backend.bat succeeded and is healthy before releasing %TAG%.
git push origin %BRANCH%
if errorlevel 1 exit /b 1

git tag -a %TAG% -m "Beta release %TAG%"
if errorlevel 1 exit /b 1
git push origin %TAG%
if errorlevel 1 exit /b 1

timeout /t 5 /nobreak >nul
for /f "delims=" %%R in ('gh run list --repo vnkdevelop/zabor-desktop --workflow release.yml --limit 1 --json databaseId --jq ".[0].databaseId"') do set "RUN_ID=%%R"
if not defined RUN_ID (
    echo ERROR: Could not resolve release.yml run ID.
    exit /b 1
)

echo Watching release.yml run %RUN_ID% for %TAG%...
gh run watch %RUN_ID% --repo vnkdevelop/zabor-desktop --exit-status
exit /b %errorlevel%
