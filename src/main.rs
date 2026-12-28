//! Vupt: histórico de clipboard + alternador de janelas. Ver SPEC.md.
//! Barra de menus, Acessibilidade, event tap, histórico de clipboard e alternador de janelas.

mod clipboard;
mod config;
mod hotkeys;
mod palette;
mod permissions;
mod store;
mod switcher;
mod sys;
mod window;

use objc2::{sel, AnyThread, MainThreadMarker};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSImage, NSMenu, NSMenuItem, NSRunningApplication, NSStatusBar,
    NSVariableStatusItemLength,
};
use objc2_foundation::{ns_string, NSBundle, NSData, NSSize, NSUserDefaults};

fn main() {
    let mtm = MainThreadMarker::new().expect("precisa rodar na thread principal");
    if already_running() {
        return;
    }
    let app = NSApplication::sharedApplication(mtm);
    // Fica no Dock até a pessoa fechar (⌘Q); o window.rs guarda a escolha. No login
    // (--background) só não abre o painel.
    let snapshot = std::env::var_os("VUPT_SNAPSHOT").is_some();
    let background = std::env::args().any(|arg| arg == "--background");
    let defaults = NSUserDefaults::standardUserDefaults();
    if !snapshot && !background {
        defaults.removeObjectForKey(ns_string!("foraDoDock")); // aberto pela pessoa: volta ao Dock
    }
    app.setActivationPolicy(if snapshot || (background && defaults.boolForKey(ns_string!("foraDoDock"))) {
        NSApplicationActivationPolicy::Accessory
    } else {
        NSApplicationActivationPolicy::Regular
    });

    // Item novo entra à esquerda de todos, e com a barra cheia isso é atrás do recorte da câmera.
    // Só na primeira vez, nasce perto do relógio; depois vale onde a pessoa arrastar (⌘).
    // ponytail: chave interna do AppKit; se um dia mudar, o ícone só volta a nascer à esquerda.
    let place = ns_string!("NSStatusItem Preferred Position vupt");
    if !snapshot && defaults.objectForKey(place).is_none() {
        defaults.setDouble_forKey(0.0, place);
    }
    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    item.setAutosaveName(Some(ns_string!("vupt")));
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
    window::init(mtm, &menu, &app, &item);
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
    // Sem alvo, a ação sobe até o delegate do app (window.rs), que sai de verdade.
    let quit = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            ns_string!("Sair do Vupt"),
            Some(sel!(reallyQuit:)),
            ns_string!("q"),
        )
    };
    menu.addItem(&quit);

    if let Ok(dir) = std::env::var("VUPT_SNAPSHOT") {
        window::snapshot(&dir);
        return;
    }
    // Depois da conferência, que não pode mexer em nada: isto regrava o item de login.
    config::sync_login_item();
    hotkeys::listen();
    permissions::when_trusted(hotkeys::install);

    if !background {
        window::show();
    }

    app.run();
}

/// O item de início de sessão e a reabertura de apps do macOS podem subir o Vupt duas vezes:
/// dois ícones, o dobro de memória e cada cópia gravando o clipboard. Fica a de menor pid.
/// Fora do .app (testes, imagens de conferência) não há identificador e nada é checado.
fn already_running() -> bool {
    let Some(id) = NSBundle::mainBundle().bundleIdentifier() else { return false };
    let me = std::process::id() as i32;
    NSRunningApplication::runningApplicationsWithBundleIdentifier(&id).iter().any(|other| other.processIdentifier() < me)
}
