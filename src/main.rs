//! Vupt: histórico de clipboard + alternador de janelas. Ver SPEC.md.
//! Barra de menus, Acessibilidade, event tap, histórico de clipboard e alternador de janelas.

mod clipboard;
mod config;
mod hotkeys;
mod permissions;
mod store;
mod switcher;
mod sys;
mod window;

use objc2::{sel, AnyThread, MainThreadMarker};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSImage, NSMenu, NSMenuItem, NSStatusBar,
    NSVariableStatusItemLength,
};
use objc2_foundation::{ns_string, NSData, NSSize};

fn main() {
    let mtm = MainThreadMarker::new().expect("precisa rodar na thread principal");
    let app = NSApplication::sharedApplication(mtm);
    // Sem ícone no Dock, mesmo rodando fora do .app (no bundle, LSUIElement faz o mesmo).
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = item.button(mtm) {
        // Símbolo do kit de marca (brand/), embutido para valer também fora do .app.
        // Template: o sistema pinta conforme o tema claro ou escuro.
        let png = include_bytes!("../brand/macOS/MenuBarIcon.imageset/menu@2x.png");
        match NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(png)) {
            Some(icon) => {
                icon.setSize(NSSize::new(18.0, 18.0));
                icon.setTemplate(true);
                button.setImage(Some(&icon));
            }
            None => button.setTitle(ns_string!("V")),
        }
    }
    let menu = NSMenu::new(mtm);
    window::init(mtm, &menu, &app);
    if config::get().clipboard_enabled {
        clipboard::init(mtm, &menu);
    }
    if config::get().config_error {
        // Sem ação, o item aparece desabilitado: serve de aviso.
        let warn = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                ns_string!("Erro no config.toml: clipboard desligado"),
                None,
                ns_string!(""),
            )
        };
        menu.addItem(&warn);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
    }
    config::sync_login_item();
    // Sem alvo, a ação sobe até o NSApplication, que responde a terminate:.
    let quit = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            ns_string!("Sair do Vupt"),
            Some(sel!(terminate:)),
            ns_string!("q"),
        )
    };
    menu.addItem(&quit);
    item.setMenu(Some(&menu));

    if let Ok(dir) = std::env::var("VUPT_SNAPSHOT") {
        window::snapshot(&dir);
        return;
    }
    permissions::when_trusted(hotkeys::install);

    // Aberto pelo Finder ou por Apps, mostra a janela; no login (--background), só o ícone.
    if !std::env::args().any(|arg| arg == "--background") {
        window::show();
    }

    app.run();
}
