#!/bin/sh
# Monta target/Vupt.app e assina. Uso: ./bundle.sh [--install]  (copia para /Applications)
set -eu
cd "$(dirname "$0")"
cargo build --release

APP=target/Vupt.app
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS"
cp target/release/vupt "$APP/Contents/MacOS/vupt"
RES=$APP/Contents/Resources
mkdir -p "$RES"
# Ícone: Vupt.icon traz as versões clara e escura (macOS 26); sem o Xcode, vai o .icns do kit.
if ! xcrun actool brand/macOS/Vupt.icon --compile "$RES" --app-icon Vupt --platform macosx \
    --minimum-deployment-target 13.0 --output-partial-info-plist target/icon.plist >/dev/null 2>&1; then
    cp brand/macOS/vupt.icns "$RES/Vupt.icns"
fi
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.lacerdamix.vupt</string>
<key>CFBundleName</key><string>Vupt</string>
<key>CFBundleExecutable</key><string>vupt</string>
<key>CFBundleIconFile</key><string>Vupt</string>
<key>CFBundleIconName</key><string>Vupt</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$VERSION</string>
<key>CFBundleVersion</key><string>$VERSION</string>
<key>LSMinimumSystemVersion</key><string>13.0</string>
<key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
<key>LSUIElement</key><true/>
<key>NSHighResolutionCapable</key><true/>
<key>NSAppleEventsUsageDescription</key><string>O Vupt lista e desliga os apps que abrem no login quando você pede.</string>
<key>NSDesktopFolderUsageDescription</key><string>O Vupt lista os maiores arquivos desta pasta quando você clica em Analisar.</string>
<key>NSDocumentsFolderUsageDescription</key><string>O Vupt lista os maiores arquivos desta pasta quando você clica em Analisar.</string>
<key>NSDownloadsFolderUsageDescription</key><string>O Vupt lista os maiores arquivos desta pasta quando você clica em Analisar.</string>
</dict></plist>
PLIST

# Com um certificado de verdade a permissão de Acessibilidade sobrevive a cada build;
# com a assinatura ad-hoc (-) o macOS pede de novo toda vez que o binário muda.
ID=${VUPT_SIGN_ID:-$(security find-identity -v -p codesigning | sed -n 's/.*"\(Apple Development[^"]*\)".*/\1/p' | head -1)}
# Runtime protegido: sem ele, qualquer processo injetaria uma dylib (DYLD_INSERT_LIBRARIES)
# e herdaria a permissão de Acessibilidade do Vupt.
# O runtime protegido só deixa falar com o System Events (apps do login) com este direito.
cat > target/vupt.entitlements <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>com.apple.security.automation.apple-events</key><true/></dict></plist>
PLIST
codesign --force --options runtime --entitlements target/vupt.entitlements --sign "${ID:--}" "$APP"
codesign --verify --strict "$APP"
echo "ok: $APP ($(du -sh "$APP" | cut -f1)), assinatura: ${ID:-ad-hoc}"

if [ "${1:-}" = "--install" ]; then
    rm -rf /Applications/Vupt.app
    cp -R "$APP" /Applications/
    echo "instalado em /Applications/Vupt.app"
fi
