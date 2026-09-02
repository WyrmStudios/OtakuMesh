@echo off
setlocal enabledelayedexpansion
title OtakuMesh Build and Release
cd /d "%~dp0"

set GITHUB_REPO=WyrmStudios/OtakuMesh
set GITHUB_URL=https://github.com/WyrmStudios/OtakuMesh.git
set PRIVATE_KEY_PATH=%USERPROFILE%\.tauri\otakumesh.key

echo ============================================
echo  OtakuMesh - Build and Release
echo ============================================
echo.

:: Check gh is installed
where gh >nul 2>&1
if %errorlevel% neq 0 (
    echo ERROR: GitHub CLI is not installed.
    echo Download from: https://cli.github.com/
    pause & exit /b 1
)

:: Read version from the desktop app's own Tauri config (this is what
:: determines the actual installer/bundle filenames, not desktop/package.json)
for /f "delims=" %%v in ('node -e "process.stdout.write(require('./desktop/src-tauri/tauri.conf.json').version)"') do set VERSION=%%v
if "!VERSION!"=="" (
    echo ERROR: Could not read version from desktop\src-tauri\tauri.conf.json.
    pause & exit /b 1
)
set TAG=v!VERSION!

:: Use whatever branch this repo is actually on, rather than assuming "main"
for /f "delims=" %%b in ('git rev-parse --abbrev-ref HEAD 2^>nul') do set BRANCH=%%b
if "!BRANCH!"=="" set BRANCH=master

echo Version: !TAG! (set this in desktop\src-tauri\tauri.conf.json before building)
echo Branch:  !BRANCH!
echo.
set /p CONFIRM=Press Enter to build and release !TAG!, or Ctrl+C to cancel...
echo.

:: Make sure the GitHub remote is wired up
git remote get-url origin >nul 2>&1
if %errorlevel% neq 0 (
    if not exist ".git" git init
    git remote add origin %GITHUB_URL%
)

:: Initialize repo on GitHub if empty
gh api repos/%GITHUB_REPO%/commits >nul 2>&1
if %errorlevel% neq 0 (
    echo Repo is empty - pushing initial commit...
    git push -u origin !BRANCH!
)

:: Propagate the canonical version (tauri.conf.json) to Cargo.toml, both
:: package.json files, both extension manifests, and the README title
echo Syncing version across the project...
node scripts\sync-version.mjs
if %errorlevel% neq 0 (
    echo ERROR: version sync failed - see errors above.
    pause & exit /b 1
)
echo.

:: Push source code to GitHub before building
echo Pushing source code to GitHub...
git add -A
git commit -m "Release !TAG!" 2>nul || echo Nothing new to commit.
git pull origin !BRANCH! --rebase
if !errorlevel! neq 0 (
    echo ERROR: git pull failed. Resolve conflicts manually and try again.
    pause & exit /b 1
)
git push origin !BRANCH!
if !errorlevel! neq 0 (
    echo ERROR: git push failed. Check your remote and credentials.
    pause & exit /b 1
)
echo.

:: Check private key exists
if not exist "!PRIVATE_KEY_PATH!" (
    echo ERROR: Signing key not found at !PRIVATE_KEY_PATH!
    echo Run: pnpm tauri signer generate -w "!PRIVATE_KEY_PATH!" --ci
    pause & exit /b 1
)

:: Build the desktop app (TAURI_SIGNING_PRIVATE_KEY tells Tauri to sign the
:: update artifact; the key was generated with an empty password via
:: --ci — if you ever regenerate it with a real password, set
:: TAURI_SIGNING_PRIVATE_KEY_PASSWORD below instead of leaving it empty,
:: otherwise the build hangs waiting on a password prompt with no console
:: attached to answer it)
echo Building OtakuMesh desktop !TAG! - this takes 5-15 minutes...
echo.
set TAURI_SIGNING_PRIVATE_KEY=!PRIVATE_KEY_PATH!
set TAURI_SIGNING_PRIVATE_KEY_PASSWORD=
cd /d "%~dp0desktop"
echo (SKIPPING REAL BUILD FOR REPRO TEST)
if %errorlevel% neq 0 (
    echo.
    echo BUILD FAILED - desktop app - see errors above.
    cd /d "%~dp0"
    pause & exit /b 1
)
cd /d "%~dp0"

:: Find installer + its updater signature. Tauri v2's NSIS updater signs the
:: setup.exe itself (no separate .nsis.zip archive — that was v1 behavior),
:: so the same file is both the human-facing installer and the update
:: artifact the auto-updater downloads and silently re-runs.
set EXE_PATH=
set EXE_NAME=
set SIG_PATH=
for /r "desktop\src-tauri\target\release\bundle\nsis" %%f in (*setup.exe) do (
    set EXE_PATH=%%f
    set EXE_NAME=%%~nxf
)
for /r "desktop\src-tauri\target\release\bundle\nsis" %%f in (*setup.exe.sig) do set SIG_PATH=%%f

if "!EXE_PATH!"=="" (
    echo ERROR: Installer not found after build.
    pause & exit /b 1
)
if "!SIG_PATH!"=="" (
    echo ERROR: Signature file (.exe.sig) not found. Check TAURI_SIGNING_PRIVATE_KEY / TAURI_SIGNING_PRIVATE_KEY_PASSWORD.
    pause & exit /b 1
)

:: Read signature
set SIGNATURE=
for /f "usebackq delims=" %%s in ("!SIG_PATH!") do set SIGNATURE=%%s

:: Get today's date in ISO-8601
for /f "delims=" %%d in ('powershell -NoProfile -Command "Get-Date -Format 'yyyy-MM-ddTHH:mm:ssZ'"') do set PUB_DATE=%%d

:: Generate latest.json (uses the installer's real filename, not a guessed pattern)
set EXE_URL=https://github.com/%GITHUB_REPO%/releases/download/!TAG!/!EXE_NAME!
(
    echo {
    echo   "version": "!VERSION!",
    echo   "pub_date": "!PUB_DATE!",
    echo   "platforms": {
    echo     "windows-x86_64": {
    echo       "url": "!EXE_URL!",
    echo       "signature": "!SIGNATURE!"
    echo     }
    echo   }
    echo }
) > latest.json

echo.
echo Found: !EXE_PATH!
echo Manifest: latest.json
echo.

:: Build the browser extension (Chrome/Edge/Opera/Brave share one MV3 build, Firefox needs its own)
echo Building browser extension...
cd /d "%~dp0extension"
call pnpm build
if %errorlevel% neq 0 (
    echo.
    echo BUILD FAILED - extension - see errors above.
    cd /d "%~dp0"
    pause & exit /b 1
)
cd /d "%~dp0"

set CHROME_ZIP=OtakuMesh-Extension-Chromium-!TAG!.zip
set FIREFOX_ZIP=OtakuMesh-Extension-Firefox-!TAG!.zip
if exist "!CHROME_ZIP!" del "!CHROME_ZIP!"
if exist "!FIREFOX_ZIP!" del "!FIREFOX_ZIP!"
powershell -NoProfile -Command "Compress-Archive -Path 'extension\dist\chrome\*' -DestinationPath '!CHROME_ZIP!' -Force"
if not exist "!CHROME_ZIP!" (
    echo ERROR: Failed to zip the Chromium extension build.
    pause & exit /b 1
)
powershell -NoProfile -Command "Compress-Archive -Path 'extension\dist\firefox\*' -DestinationPath '!FIREFOX_ZIP!' -Force"
if not exist "!FIREFOX_ZIP!" (
    echo ERROR: Failed to zip the Firefox extension build.
    pause & exit /b 1
)

echo Extension (Chrome/Edge/Opera/Brave): !CHROME_ZIP!
echo Extension (Firefox): !FIREFOX_ZIP!
echo.
echo Uploading OtakuMesh !TAG! to GitHub...
echo (SKIPPING REAL UPLOAD FOR REPRO TEST)
set UPLOAD_RESULT=0

:: Keep the extension zips locally (deleted on every run's start instead,
:: see top of the extension-build section) so they're ready to upload by
:: hand to the Chrome Web Store / Edge Add-ons / Firefox AMO / Opera
:: Add-ons dashboards whenever the extension itself changed this release —
:: those stores don't pull from GitHub, so this upload stays a manual step
:: every time. latest.json is desktop-updater-only, safe to clean up.
del latest.json 2>nul

if !UPLOAD_RESULT! neq 0 (
    echo.
    echo Upload failed. Run: gh auth login
    pause & exit /b 1
)

echo.
echo ============================================
echo  Done! Share this link:
echo  https://github.com/%GITHUB_REPO%/releases/latest
echo.
echo  Extension zips kept locally - upload by hand if changed:
echo    !CHROME_ZIP!
echo    !FIREFOX_ZIP!
echo ============================================
pause
