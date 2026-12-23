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
# ponytail: sem icon.icns; o app não aparece no Dock, só no Finder e nos Ajustes.
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.lacerdamix.vupt</string>
<key>CFBundleName</key><string>Vupt</string>
<key>CFBundleExecutable</key><string>vupt</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$VERSION</string>
<key>CFBundleVersion</key><string>$VERSION</string>
<key>LSMinimumSystemVersion</key><string>13.0</string>
<key>LSUIElement</key><true/>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST

# Com um certificado de verdade a permissão de Acessibilidade sobrevive a cada build;
# com a assinatura ad-hoc (-) o macOS pede de novo toda vez que o binário muda.
ID=${VUPT_SIGN_ID:-$(security find-identity -v -p codesigning | sed -n 's/.*"\(Apple Development[^"]*\)".*/\1/p' | head -1)}
# Runtime protegido: sem ele, qualquer processo injetaria uma dylib (DYLD_INSERT_LIBRARIES)
# e herdaria a permissão de Acessibilidade do Vupt.
codesign --force --options runtime --sign "${ID:--}" "$APP"
codesign --verify --strict "$APP"
echo "ok: $APP ($(du -sh "$APP" | cut -f1)), assinatura: ${ID:-ad-hoc}"

if [ "${1:-}" = "--install" ]; then
    rm -rf /Applications/Vupt.app
    cp -R "$APP" /Applications/
    echo "instalado em /Applications/Vupt.app"
fi
