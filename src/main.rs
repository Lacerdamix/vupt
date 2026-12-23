//! Vupt: histórico de clipboard + alternador de janelas. Ver SPEC.md.
//! Barra de menus, Acessibilidade, event tap, histórico de clipboard e alternador de janelas.

mod clipboard;
mod config;
mod hotkeys;
mod permissions;
mod store;
mod switcher;

use objc2::{sel, MainThreadMarker};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSMenu, NSMenuItem, NSStatusBar,
    NSVariableStatusItemLength,
};
use objc2_foundation::ns_string;

fn main() {
    let mtm = MainThreadMarker::new().expect("precisa rodar na thread principal");
    let app = NSApplication::sharedApplication(mtm);
    // Sem ícone no Dock, mesmo rodando fora do .app (no bundle, LSUIElement faz o mesmo).
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = item.button(mtm) {
        // ponytail: letra no lugar do ícone; trocar por imagem quando houver icon.icns
        button.setTitle(ns_string!("V"));
    }
    let menu = NSMenu::new(mtm);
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

    permissions::when_trusted(hotkeys::install);

    app.run();
}
