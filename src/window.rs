//! Painel principal, no estilo da Central de Controle: abre sob o ícone da barra de menus,
//! fecha ao clicar fora e guarda o que já foi analisado entre uma abertura e outra.
//! Só consome enquanto está aberto: o temporizador nasce ao abrir e morre ao fechar.

use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSEvent, NSScreen,
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication, NSApplicationActivationPolicy, NSAutoresizingMaskOptions,
    NSApplicationDelegate, NSApplicationTerminateReply, NSBackingStoreType, NSBox, NSBoxType, NSButton, NSCellImagePosition, NSColor,
    NSEventMask, NSEventModifierFlags, NSEventType, NSFont, NSImage, NSImageView, NSLineBreakMode, NSMenu, NSMenuItem,
    NSPanel, NSRunningApplication, NSStatusItem, NSTextAlignment, NSTextField, NSTitlePosition, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindowButton,
    NSWindowCollectionBehavior, NSWindowDelegate, NSWindowStyleMask, NSWindowTitleVisibility, NSWorkspace,
};
use objc2_foundation::{
    ns_string, NSBundle, NSData, NSFileManager, NSFileSystemFreeSize, NSFileSystemSize, NSHomeDirectory,
    NSNotification, NSNumber, NSPoint, NSProcessInfo, NSRect, NSSize, NSString, NSTimer, NSURL, NSUserDefaults,
};

use crate::{clipboard, config, hotkeys, palette, permissions, switcher, sys};

const W: f64 = 400.0;
const H: f64 = 620.0;
const PAD: f64 = 16.0;
const BAR_W: f64 = W - 2.0 * PAD;
const TILE_W: f64 = (BAR_W - 12.0) / 2.0;
const TILE_H: f64 = 100.0;

// Páginas, na ordem de `SECTIONS`.
const HOME: usize = 0;
const WINDOWS: usize = 1;
const CLIPBOARD: usize = 2;
const STORAGE: usize = 3;
const MEMORY: usize = 4;
const SETTINGS: usize = 5;
/// O que abre sozinho no login; chega-se por Ajustes.
const LOGIN: usize = 6;

/// Linhas das listas de janelas e do histórico.
const LIST_ROWS: usize = 12;
const AGENT_ROWS: usize = 14;
const RECENT: usize = 5;
const ROWS: usize = 13;
const ST_ROWS: usize = 12;
/// Abaixo disto não vale a linha na lista.
const MIN_CACHE: u64 = 10 << 20;
const MIN_BIG: u64 = 100 << 20;
/// Quantos itens cada lista guarda; a tela mostra `ST_ROWS` por página.
const LIST_MAX: usize = 60;
/// Abas: nome, x e largura.
const ST_MODES: [(&str, f64, f64); 4] =
    [("Caches", 0.0, 50.0), ("Arquivos", 60.0, 60.0), ("Projetos", 130.0, 60.0), ("Apps", 200.0, 36.0)];
const BIG: usize = 1;
/// Pastas que o projeto recria: node_modules, target, .venv.
const PROJECTS: usize = 2;
const APPS: usize = 3;
/// Lista do app escolhido na aba Apps: o app e o que ele deixou em ~/Library.
const DETAIL: usize = 4;

// Ações rápidas (tag do botão), na ordem das linhas de Ajustes.
const Q_LOGIN: usize = 0;
const Q_AGENTS: usize = 1;
const Q_DOCK: usize = 2;
const Q_PAUSE: usize = 3;
/// Os quatro atalhos, na ordem de config::HOT_*.
const Q_HOTKEY: usize = 4;
const Q_AX: usize = 8;
const Q_CONFIG: usize = 9;
const Q_QUIT: usize = 10;
/// Fora das linhas: abre os Itens de Início nos Ajustes do Sistema.
const Q_LOGIN_PANE: usize = 11;
/// Fora das linhas: lista também os apps de "Abrir ao iniciar sessão".
const Q_LOGIN_APPS: usize = 12;
/// Fora das linhas: 1 hora acordado, depois até desligar, depois normal.
const Q_AWAKE: usize = 13;
const SETTINGS_ROWS: [&str; 11] = [
    "Abrir o Vupt no login",
    "O que mais abre sozinho",
    "Mostrar no Dock",
    "Clipboard",
    "Atalho do histórico",
    "Atalho do alternador",
    "Atalho da paleta de comandos",
    "Atalho de colar sem formato",
    "Permissão de Acessibilidade",
    "Editar o config.toml",
    "Encerrar o Vupt",
];

// Cores do kit (brand/tokens).
const CARBON: u32 = 0x111113;
const GRAPHITE: u32 = 0x242428;
pub(crate) const VOLT: u32 = 0xC8FA75;
pub(crate) const CLOUD: u32 = 0xF5F5F3;
const MUTED: u32 = 0xA1A1AA;

const SECTIONS: [(&str, &[u8]); 7] = [
    ("Visão geral", include_bytes!("../brand/icons/ui/overview.svg")),
    ("Janelas", include_bytes!("../brand/icons/ui/windows.svg")),
    ("Clipboard", include_bytes!("../brand/icons/ui/clipboard.svg")),
    ("Armazenamento", include_bytes!("../brand/icons/ui/storage.svg")),
    ("Memória", include_bytes!("../brand/icons/ui/memory.svg")),
    ("Ajustes", include_bytes!("../brand/icons/ui/settings.svg")),
    ("Abrem sozinhos", &[]), // sem bloco na tela inicial, não usa ícone
];
/// Blocos da tela inicial, na ordem em que aparecem.
const TILES: [usize; 4] = [CLIPBOARD, WINDOWS, STORAGE, MEMORY];

thread_local! {
    static CONTROLLER: OnceCell<Retained<Controller>> = const { OnceCell::new() };
}

/// Bloco da tela inicial: o resumo e a barrinha (memória e disco).
struct Tile {
    /// O atalho, no canto do bloco.
    hint: Retained<NSTextField>,
    value: Retained<NSTextField>,
    bar: Retained<NSBox>,
}

/// Linha clicável de uma lista: fundo, texto e o canto direito.
struct Row {
    cell: Retained<NSBox>,
    main: Retained<NSTextField>,
    side: Retained<NSTextField>,
}

/// Linha de processo: nome, memória, CPU e o botão "Encerrar".
struct ProcRow {
    labels: [Retained<NSTextField>; 3],
    quit: Retained<NSBox>,
}

struct Ivars {
    panel: Retained<NSPanel>,
    item: Retained<NSStatusItem>,
    menu: Retained<NSMenu>,
    pages: Vec<Retained<NSView>>,
    /// Linha de aviso no pé de cada página.
    foots: Vec<Retained<NSTextField>>,
    tiles: Vec<Tile>,
    recent: Vec<Row>,
    /// Interruptores da tela inicial: clipboard e Dock.
    toggles: Vec<Row>,
    win_rows: Vec<Row>,
    wins: RefCell<Vec<switcher::Win>>,
    clip_rows: Vec<Row>,
    /// "fixar" ou "fixo" em cada linha do histórico.
    clip_pins: Vec<Retained<NSTextField>>,
    clip_offset: Cell<usize>,
    clip_pager: Retained<NSTextField>,
    clip_clear: (Retained<NSBox>, Retained<NSTextField>),
    /// "Limpar" pede um segundo clique.
    clear_armed: Cell<bool>,
    set_rows: Vec<Row>,
    agent_rows: Vec<Row>,
    agents: RefCell<Vec<sys::Agent>>,
    agent_offset: Cell<usize>,
    agent_pager: Retained<NSTextField>,
    login_rx: RefCell<Option<Receiver<Option<Vec<sys::Agent>>>>>,
    mem_head: Retained<NSTextField>,
    mem_stats: [Retained<NSTextField>; 2],
    bar: Retained<NSBox>,
    rows: Vec<ProcRow>,
    procs: RefCell<Vec<sys::Proc>>,
    timer: RefCell<Option<Retained<NSTimer>>>,
    current: Cell<usize>,
    total_mem: u64,
    /// Quando o painel fechou por perder o foco: o clique no ícone que causou isso não o reabre.
    closed_at: Cell<Option<Instant>>,
    /// "Sair do Vupt" de verdade; sem isto, encerrar só tira o app do Dock.
    really_quit: Cell<bool>,
    st_head: Retained<NSTextField>,
    st_bar: Retained<NSBox>,
    st_tabs: Vec<Retained<NSTextField>>,
    /// Marca, nome e tamanho de cada linha.
    st_rows: Vec<(Retained<NSBox>, Retained<NSTextField>, Retained<NSTextField>)>,
    /// Itens marcados para a Lixeira, na ordem da lista do modo atual.
    checked: RefCell<Vec<bool>>,
    /// Primeiro item da página mostrada.
    offset: Cell<usize>,
    st_pager: Retained<NSTextField>,
    /// Botão "Mover para a Lixeira": fundo e texto, que mudam quando há algo marcado.
    st_trash: (Retained<NSBox>, Retained<NSTextField>),
    /// Caches, maiores arquivos, pastas de projeto, apps e o detalhe do app escolhido.
    scan: RefCell<[Vec<sys::Item>; 5]>,
    scanned: Cell<bool>,
    mode: Cell<usize>,
    /// Existe enquanto a análise roda em outra thread.
    rx: RefCell<Option<Receiver<[Vec<sys::Item>; 4]>>>,
    /// Existe enquanto os restos de um app são medidos: a lista e quantos vêm marcados.
    detail_rx: RefCell<Option<Receiver<(Vec<sys::Item>, usize)>>>,
}

define_class!(
    // SAFETY: NSObject não tem exigências de subclasse e Controller não implementa Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "VuptWindowController"]
    #[ivars = Ivars]
    struct Controller;

    unsafe impl NSObjectProtocol for Controller {}

    unsafe impl NSWindowDelegate for Controller {
        /// Clicou fora: fecha, como a Central de Controle.
        #[unsafe(method(windowDidResignKey:))]
        fn resigned_key(&self, _notification: &NSNotification) {
            if self.ivars().panel.isVisible() {
                self.hide();
                self.ivars().closed_at.set(Some(Instant::now()));
            }
        }
    }

    unsafe impl NSApplicationDelegate for Controller {
        /// Abrir o app de novo (Finder, Apps, Spotlight, Dock) devolve o ícone ao Dock e mostra o painel.
        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn reopen(&self, app: &NSApplication, _visible: bool) -> bool {
            set_dock(app, true);
            self.show();
            true
        }

        /// ⌘Q e "Encerrar" do Dock só tiram o Vupt do Dock: ele segue na barra de menus.
        /// Sai de verdade por "Sair do Vupt" ou quando o sistema está encerrando a sessão.
        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, app: &NSApplication) -> NSApplicationTerminateReply {
            if self.ivars().really_quit.get() || system_is_quitting() {
                return NSApplicationTerminateReply::TerminateNow;
            }
            self.hide();
            set_dock(app, false);
            NSApplicationTerminateReply::TerminateCancel
        }
    }

    impl Controller {
        #[unsafe(method(navigate:))]
        fn navigate(&self, sender: &NSButton) {
            self.select(sender.tag() as usize);
        }

        #[unsafe(method(hide:))]
        fn hide_action(&self, _sender: Option<&AnyObject>) {
            self.hide();
        }

        /// Clique no ícone da barra: abre ou fecha o painel. Clique direito (ou com ⌃/⌥): o menu.
        #[unsafe(method(statusClicked:))]
        fn status_clicked(&self, _sender: Option<&AnyObject>) {
            let ivars = self.ivars();
            let mtm = self.mtm();
            let wants_menu = NSApplication::sharedApplication(mtm).currentEvent().is_some_and(|event| {
                let mods = event.modifierFlags();
                event.r#type() == NSEventType::RightMouseUp
                    || mods.contains(NSEventModifierFlags::Control)
                    || mods.contains(NSEventModifierFlags::Option)
            });
            if wants_menu {
                // Com menu, o clique abre o menu; tirando em seguida, o próximo clique volta a ser nosso.
                ivars.item.setMenu(Some(&ivars.menu));
                if let Some(button) = ivars.item.button(mtm) {
                    unsafe { button.performClick(None) };
                }
                ivars.item.setMenu(None);
            } else if ivars.panel.isVisible() {
                self.hide();
            } else if ivars.closed_at.get().is_none_or(|at| at.elapsed().as_millis() > 300) {
                self.show();
            }
        }

        #[unsafe(method(tick:))]
        fn tick(&self, _timer: Option<&AnyObject>) {
            self.refresh();
            self.poll_login();
            self.poll_scan();
            self.poll_detail();
        }

        #[unsafe(method(quick:))]
        fn quick(&self, sender: &NSButton) {
            self.quick_action(sender.tag() as usize);
        }

        #[unsafe(method(reallyQuit:))]
        fn really_quit(&self, _sender: Option<&AnyObject>) {
            self.quick_action(Q_QUIT);
        }

        /// Recentes da tela inicial: copia o item, pronto para colar.
        #[unsafe(method(recentCopy:))]
        fn recent_copy(&self, sender: &NSButton) {
            self.copy(&self.ivars().recent, clipboard::pinned(), sender.tag() as usize, HOME);
        }

        #[unsafe(method(clipCopy:))]
        fn clip_copy(&self, sender: &NSButton) {
            let ivars = self.ivars();
            self.copy(&ivars.clip_rows, ivars.clip_offset.get(), sender.tag() as usize, CLIPBOARD);
        }

        #[unsafe(method(clipDelete:))]
        fn clip_delete(&self, sender: &NSButton) {
            self.clip_change(sender.tag() as usize, clipboard::remove);
        }

        /// Fixa o item da linha, ou solta se já estava fixado.
        #[unsafe(method(clipPin:))]
        fn clip_pin(&self, sender: &NSButton) {
            self.clip_change(sender.tag() as usize, clipboard::pin);
        }

        /// Página anterior (tag 0) ou próxima (tag 1) do histórico.
        #[unsafe(method(clipPage:))]
        fn clip_page(&self, sender: &NSButton) {
            let ivars = self.ivars();
            let offset = ivars.clip_offset.get();
            if sender.tag() == 0 {
                ivars.clip_offset.set(offset.saturating_sub(LIST_ROWS));
            } else if offset + LIST_ROWS < clipboard::count() {
                ivars.clip_offset.set(offset + LIST_ROWS);
            }
            self.draw_clips();
        }

        /// Liga ou desliga o agente da linha. Tem volta: é só clicar de novo.
        #[unsafe(method(agentToggle:))]
        fn agent_toggle(&self, sender: &NSButton) {
            let ivars = self.ivars();
            let index = ivars.agent_offset.get() + sender.tag() as usize;
            let Some((label, on, app)) = ivars.agents.borrow().get(index).map(|a| (a.label.clone(), a.on, a.app.clone())) else { return };
            let done = match &app {
                Some(path) => sys::set_login_app(&home(), path, !on),
                None => sys::set_agent(&home(), &label, !on),
            };
            let text = match (done, on) {
                (false, _) => "O macOS não aceitou a troca.",
                (true, true) => "Desligado. Segue aberto agora; não abre no próximo login.",
                (true, false) => "Ligado de novo: volta a abrir no próximo login.",
            };
            // Relê: a linha mostra o que o launchd diz, não o que se esperava.
            let apps = if app.is_some() {
                sys::login_apps(&home()).unwrap_or_default()
            } else {
                ivars.agents.take().into_iter().filter(|a| a.app.is_some()).collect()
            };
            self.set_agents(apps);
            self.say(LOGIN, text);
        }

        /// Página anterior (tag 0) ou próxima (tag 1) da lista do que abre sozinho.
        #[unsafe(method(agentPage:))]
        fn agent_page(&self, sender: &NSButton) {
            let ivars = self.ivars();
            let offset = ivars.agent_offset.get();
            if sender.tag() == 0 {
                ivars.agent_offset.set(offset.saturating_sub(AGENT_ROWS));
            } else if offset + AGENT_ROWS < ivars.agents.borrow().len() {
                ivars.agent_offset.set(offset + AGENT_ROWS);
            }
            self.draw_agents();
        }

        /// Apagar o histórico não tem volta: o primeiro clique só arma, o segundo apaga.
        #[unsafe(method(clipClear:))]
        fn clip_clear(&self, _sender: Option<&AnyObject>) {
            let ivars = self.ivars();
            if clipboard::count() == clipboard::pinned() {
                return;
            }
            if ivars.clear_armed.replace(true) {
                clipboard::clear();
                self.say(CLIPBOARD, "Histórico apagado. Os fixados ficam.");
            } else {
                self.say(CLIPBOARD, "Isso apaga o histórico (menos os fixados) e não tem volta. Clique de novo para confirmar.");
            }
            self.draw_clips();
        }

        #[unsafe(method(winFocus:))]
        fn win_focus(&self, sender: &NSButton) {
            if let Some(win) = self.ivars().wins.borrow().get(sender.tag() as usize) {
                win.focus();
            }
            self.hide();
        }

        /// Pede ao app para fechar, como ⌘Q: ele ainda pode perguntar sobre o que não foi salvo.
        #[unsafe(method(procQuit:))]
        fn proc_quit(&self, sender: &NSButton) {
            let ivars = self.ivars();
            let Some((pid, name)) = ivars.procs.borrow().get(sender.tag() as usize).map(|p| (p.pid, p.name.clone())) else {
                return;
            };
            if let Some(app) = app_of(pid) {
                app.terminate();
                self.say(MEMORY, &format!("Pedi para o {name} fechar."));
            }
        }

        #[unsafe(method(storageMode:))]
        fn storage_mode(&self, sender: &NSButton) {
            self.ivars().mode.set(sender.tag() as usize);
            self.ivars().detail_rx.take();
            self.render_storage(None);
        }

        /// Página anterior (tag 0) ou próxima (tag 1) da lista.
        #[unsafe(method(page:))]
        fn page(&self, sender: &NSButton) {
            let ivars = self.ivars();
            let len = ivars.scan.borrow()[ivars.mode.get()].len();
            let offset = ivars.offset.get();
            if sender.tag() == 0 && offset >= ST_ROWS {
                ivars.offset.set(offset - ST_ROWS);
            } else if sender.tag() == 1 && offset + ST_ROWS < len {
                ivars.offset.set(offset + ST_ROWS);
            }
            self.draw_rows();
        }

        #[unsafe(method(scan:))]
        fn scan(&self, _sender: Option<&AnyObject>) {
            let ivars = self.ivars();
            if ivars.rx.borrow().is_some() {
                return;
            }
            let (tx, rx) = mpsc::channel();
            let home = home();
            // Varrer a pasta pessoal leva de segundos a minutos; fora da thread principal.
            std::thread::spawn(move || {
                let _ = tx.send([
                    sys::caches(&home, MIN_CACHE, LIST_MAX),
                    sys::big_files(&home, MIN_BIG, LIST_MAX),
                    sys::project_dirs(&home, MIN_CACHE, LIST_MAX),
                    sys::apps(&sys::app_dirs(&home), LIST_MAX),
                ]);
            });
            ivars.rx.replace(Some(rx));
            self.render_storage(None);
        }

        #[unsafe(method(toggle:))]
        fn toggle(&self, sender: &NSButton) {
            self.toggle_row(sender.tag() as usize);
        }

        /// Só o que está marcado, e só para a Lixeira: dá para recuperar.
        #[unsafe(method(trash:))]
        fn trash(&self, _sender: Option<&AnyObject>) {
            let ivars = self.ivars();
            let home = home();
            let manager = NSFileManager::defaultManager();
            let (mut moved, mut bytes, mut failed) = (0, 0u64, 0);
            let checked = ivars.checked.borrow().clone();
            if !checked.contains(&true) {
                return;
            }
            let mode = ivars.mode.get();
            let open = ivars.scan.borrow()[mode]
                .iter()
                .zip(&checked)
                .any(|(item, on)| *on && is_running(&item.path));
            if open {
                ivars.checked.borrow_mut().fill(false);
                self.draw_rows();
                self.update_foot(Some("Esse app está aberto. Encerre o app e tente de novo."));
                return;
            }
            {
                let mut scan = ivars.scan.borrow_mut();
                let items = &mut scan[mode];
                let mut keep = Vec::new();
                for (i, item) in items.drain(..).enumerate() {
                    if !checked.get(i).is_some_and(|on| *on) {
                        keep.push(item);
                        continue;
                    }
                    let url = NSURL::fileURLWithPath(&NSString::from_str(&item.path.to_string_lossy()));
                    if (sys::can_trash(&item.path, &home) || sys::can_trash_app(&item.path, &home))
                        && manager.trashItemAtURL_resultingItemURL_error(&url, None).is_ok()
                    {
                        moved += 1;
                        bytes += item.size;
                    } else {
                        failed += 1;
                        keep.push(item);
                    }
                }
                let done = keep.is_empty();
                *items = keep;
                scan[APPS].retain(|item| item.path.exists());
                if mode == DETAIL && done {
                    ivars.mode.set(APPS);
                }
            }
            // Na Lixeira o item segue ocupando o disco: o espaço só volta quando ela é esvaziada.
            let message = if failed > 0 {
                format!("Na Lixeira: {moved} ({}). {failed} não puderam ser movidos.", sys::human(bytes))
            } else {
                format!("Na Lixeira: {moved} ({}). Esvazie-a para liberar o espaço.", sys::human(bytes))
            };
            self.render_storage(Some(&message));
            self.refresh();
        }

    }
);

impl Controller {
    fn show(&self) {
        let ivars = self.ivars();
        let mtm = self.mtm();
        self.select(ivars.current.get());
        if ivars.timer.borrow().is_none() {
            let timer = unsafe {
                NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                    2.0,
                    self,
                    sel!(tick:),
                    None,
                    true,
                )
            };
            ivars.timer.replace(Some(timer));
        }
        // Logo abaixo do ícone da barra de menus, sem sair da tela.
        // Com mais de uma tela, o ícone "de verdade" mora só em uma delas; nas outras a barra é
        // cópia. Abre na tela onde está o ponteiro, à mesma distância da borda direita.
        let mouse = NSEvent::mouseLocation();
        let screens = NSScreen::screens(mtm);
        let anchor = ivars.item.button(mtm).and_then(|button| button.window());
        let home = anchor.as_ref().and_then(|a| a.screen());
        let screen = screens
            .iter()
            .find(|s| {
                let f = s.frame();
                mouse.x >= f.origin.x && mouse.x < f.origin.x + f.size.width && mouse.y >= f.origin.y && mouse.y <= f.origin.y + f.size.height
            })
            .or(home.clone())
            .or_else(|| NSScreen::mainScreen(mtm));
        match screen {
            Some(screen) => {
                let visible = screen.visibleFrame();
                let right = |s: &NSScreen| s.frame().origin.x + s.frame().size.width;
                let top = visible.origin.y + visible.size.height;
                // Logo ao abrir o app o ícone ainda não tem lugar na barra (fica em y = 0):
                // aí o painel vai para o canto direito, em vez de cair no pé da tela.
                let icon = anchor.zip(home).map(|(a, home)| (a.frame(), home)).filter(|(f, home)| {
                    f.origin.y >= home.visibleFrame().origin.y + home.visibleFrame().size.height - 1.0
                });
                let x = match icon {
                    Some((f, home)) => f.origin.x + f.size.width / 2.0 - W / 2.0 + right(&screen) - right(&home),
                    None => f64::MAX,
                };
                let x = x.min(visible.origin.x + visible.size.width - W - 8.0).max(visible.origin.x + 8.0);
                ivars.panel.setFrameOrigin(NSPoint::new(x, top - H - 6.0));
            }
            None => ivars.panel.center(),
        }
        // Sem ativar, o painel abriria atrás das outras janelas e não fecharia ao clicar fora.
        #[allow(deprecated)]
        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
        ivars.panel.makeKeyAndOrderFront(None);
    }

    fn hide(&self) {
        let ivars = self.ivars();
        if let Some(timer) = ivars.timer.take() {
            timer.invalidate();
        }
        hotkeys::record(None);
        ivars.panel.orderOut(None);
    }

    fn say(&self, page: usize, text: &str) {
        self.ivars().foots[page].setStringValue(&NSString::from_str(text));
    }

    fn quick_action(&self, action: usize) {
        let app = NSApplication::sharedApplication(self.mtm());
        let open = |url: Option<Retained<NSURL>>| {
            if let Some(url) = url {
                NSWorkspace::sharedWorkspace().openURL(&url);
            }
        };
        match action {
            Q_LOGIN => config::set_login_item(!config::login_item()),
            Q_AGENTS => return self.select(LOGIN),
            // Os apps de "Abrir ao iniciar sessão" só o sistema lista.
            Q_LOGIN_PANE => open(NSURL::URLWithString(ns_string!(
                "x-apple.systempreferences:com.apple.LoginItems-Settings.extension"
            ))),
            Q_DOCK => {
                let on = app.activationPolicy() != NSApplicationActivationPolicy::Regular;
                set_dock(&app, on);
            }
            Q_PAUSE => clipboard::toggle_pause(),
            Q_LOGIN_APPS => {
                let (tx, rx) = mpsc::channel();
                // Fora da thread principal: na primeira vez espera a pessoa responder ao macOS.
                std::thread::spawn(move || tx.send(sys::login_apps(&home())));
                self.ivars().login_rx.replace(Some(rx));
                self.say(LOGIN, "Lendo… se o macOS perguntar, permita o System Events.");
            }
            Q_AWAKE => {
                let ok = match sys::awake() {
                    None => sys::keep_awake(Some(3600)),
                    Some(Some(_)) => sys::keep_awake(None),
                    Some(None) => {
                        sys::let_sleep();
                        true
                    }
                };
                self.say(HOME, match sys::awake() {
                    _ if !ok => "O macOS não deixou segurar o sono.",
                    None => "O Mac volta a dormir normalmente.",
                    Some(Some(_)) => "Acordado por 1 hora. Clique de novo: até desligar.",
                    Some(None) => "Acordado até você desligar. Tampa fechada ainda dorme.",
                });
            }
            _ if (Q_HOTKEY..Q_AX).contains(&action) => {
                let which = action - Q_HOTKEY;
                if !permissions::trusted() {
                    self.say(SETTINGS, "Falta a Acessibilidade: sem ela o Vupt não vê as teclas.");
                } else if hotkeys::recording() == Some(which) {
                    self.hotkey_pressed(which, None);
                } else {
                    hotkeys::record(Some(which));
                    self.say(SETTINGS, "Aperte o novo atalho. Esc mantém o atual.");
                }
            }
            // Só abre a tela certa dos Ajustes do Sistema; quem concede é a pessoa.
            Q_AX => open(NSURL::URLWithString(ns_string!(
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            ))),
            Q_CONFIG => {
                let path = home().join(".config/vupt/config.toml");
                open(Some(NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))));
            }
            Q_QUIT => {
                self.ivars().really_quit.set(true);
                app.terminate(None);
            }
            _ => {}
        }
        self.sync_toggles();
    }

    /// Estado dos interruptores da tela inicial e das linhas de Ajustes.
    fn sync_toggles(&self) {
        let ivars = self.ivars();
        let app = NSApplication::sharedApplication(self.mtm());
        let dock = app.activationPolicy() == NSApplicationActivationPolicy::Regular;
        let recording = config::get().clipboard_enabled && !clipboard::paused();
        let clip = if !config::get().clipboard_enabled {
            "Desligado"
        } else if recording {
            "Gravando"
        } else {
            "Pausado"
        };
        let awake = sys::awake();
        let awake_text = match awake {
            None => "Desligado".to_string(),
            Some(None) => "Até desligar".to_string(),
            Some(Some(min)) => format!("Mais {min} min"),
        };
        for (toggle, on, state) in [
            (&ivars.toggles[0], recording, clip),
            (&ivars.toggles[1], awake.is_some(), &awake_text),
            (&ivars.toggles[2], dock, if dock { "Visível" } else { "Oculto" }),
        ] {
            toggle.cell.setFillColor(&color(if on { VOLT } else { GRAPHITE }, if on { 0.16 } else { 1.0 }));
            toggle.main.setTextColor(Some(&color(if on { VOLT } else { CLOUD }, 1.0)));
            toggle.side.setStringValue(&NSString::from_str(state));
        }
        let hot = |which| match hotkeys::recording() {
            Some(waiting) if waiting == which => "Aperte as teclas…".to_string(),
            _ => config::hotkey_of(which).text(),
        };
        for (tile, section) in ivars.tiles.iter().zip(TILES) {
            let hint = match section {
                CLIPBOARD if config::get().clipboard_enabled => hot(config::HOT_CLIP),
                WINDOWS if config::get().switcher_enabled => hot(config::HOT_SWITCH),
                _ => String::new(),
            };
            tile.hint.setStringValue(&NSString::from_str(&hint));
        }
        let hots = [config::HOT_CLIP, config::HOT_SWITCH, config::HOT_PALETTE, config::HOT_PLAIN].map(hot);
        let states = [
            if config::login_item() { "Ligado" } else { "Desligado" },
            "Ver",
            if dock { "Sim" } else { "Não" },
            clip,
            &hots[0],
            &hots[1],
            &hots[2],
            &hots[3],
            if permissions::trusted() { "Concedida" } else { "Falta conceder" },
            "Abrir",
            "",
        ];
        for (row, state) in ivars.set_rows.iter().zip(states) {
            row.side.setStringValue(&NSString::from_str(state));
        }
    }

    /// O tap viu uma tecla enquanto o painel esperava o novo atalho. `None`: desistiu (Esc).
    fn hotkey_pressed(&self, which: usize, new: Option<config::Hotkey>) {
        let text = match new.map(|new| config::set_hotkey(which, new)) {
            None => "Atalho mantido.",
            // Segue esperando: a pessoa tenta outro sem clicar de novo.
            Some(Err(why)) => return self.say(SETTINGS, why),
            Some(Ok(())) => "Atalho trocado. Já está valendo.",
        };
        hotkeys::record(None);
        self.say(SETTINGS, text);
        self.sync_toggles();
    }

    /// Copia o item da linha `row`, se ela ainda mostra o que está no histórico.
    fn copy(&self, rows: &[Row], offset: usize, row: usize, page: usize) {
        let Some(shown) = rows.get(row).map(|r| r.main.tag() as u64) else { return };
        if clipboard::copy(offset + row, shown) {
            self.say(page, "Copiado. É só colar com ⌘V.");
        } else {
            self.say(page, "Não deu: a lista mudou ou o arquivo saiu do lugar. Confira e clique de novo.");
            self.refresh();
        }
    }

    /// Apaga ou fixa o item da linha, conferindo antes se a linha ainda mostra o mesmo item.
    fn clip_change(&self, row: usize, act: fn(usize, u64) -> bool) {
        let ivars = self.ivars();
        let Some(shown) = ivars.clip_rows.get(row).map(|r| r.main.tag() as u64) else { return };
        if !act(ivars.clip_offset.get() + row, shown) {
            self.say(CLIPBOARD, "A lista mudou. Confira e clique de novo.");
        }
        self.draw_clips();
    }

    /// Troca a lista do que abre sozinho: os apps do login (se já lidos) e o que o launchd diz agora.
    fn set_agents(&self, mut list: Vec<sys::Agent>) {
        list.extend(sys::agents(&home()));
        self.ivars().agents.replace(list);
        self.draw_agents();
    }

    /// O temporizador de 2 s busca os apps do login que a thread leu.
    fn poll_login(&self) {
        let ivars = self.ivars();
        let result = match ivars.login_rx.borrow().as_ref() {
            Some(rx) => rx.try_recv(),
            None => return,
        };
        if matches!(result, Err(TryRecvError::Empty)) {
            return;
        }
        ivars.login_rx.take();
        match result.ok().flatten() {
            Some(apps) => {
                self.say(LOGIN, &format!("{} apps do login, no começo da lista.", apps.len()));
                ivars.agent_offset.set(0);
                self.set_agents(apps);
            }
            None => self.say(LOGIN, "Sem permissão: Ajustes › Privacidade › Automação › Vupt."),
        }
    }

    /// Preenche a página do que abre sozinho.
    fn draw_agents(&self) {
        let ivars = self.ivars();
        let agents = ivars.agents.borrow();
        let offset = ivars.agent_offset.get();
        for (i, row) in ivars.agent_rows.iter().enumerate() {
            let agent = agents.get(offset + i);
            row.cell.setHidden(agent.is_none());
            let Some(agent) = agent else { continue };
            row.main.setStringValue(&NSString::from_str(&agent.label));
            row.main.setTextColor(Some(&color(if agent.on { CLOUD } else { MUTED }, 1.0)));
            row.side.setStringValue(if agent.on { ns_string!("Ligado") } else { ns_string!("Desligado") });
            row.side.setTextColor(Some(&color(if agent.on { VOLT } else { MUTED }, 1.0)));
        }
        let pager = match agents.len() {
            0 => "Nada além do sistema abre sozinho.".to_string(),
            count => format!("{}–{} de {count}", offset + 1, (offset + AGENT_ROWS).min(count)),
        };
        ivars.agent_pager.setStringValue(&NSString::from_str(&pager));
    }

    /// Preenche a página do histórico.
    fn draw_clips(&self) {
        let ivars = self.ivars();
        let count = clipboard::count();
        let mut offset = ivars.clip_offset.get();
        if offset >= count {
            offset = count.saturating_sub(1) / LIST_ROWS * LIST_ROWS;
            ivars.clip_offset.set(offset);
        }
        fill_clips(&ivars.clip_rows, clipboard::recent(offset, LIST_ROWS), "×");
        for (i, pin) in ivars.clip_pins.iter().enumerate() {
            let pinned = offset + i < clipboard::pinned();
            pin.setStringValue(if pinned { ns_string!("fixo") } else { ns_string!("fixar") });
            pin.setTextColor(Some(&color(if pinned { VOLT } else { MUTED }, 1.0)));
        }
        let pager = match count {
            0 => "Nada copiado ainda.".to_string(),
            _ => format!("{}–{} de {count}", offset + 1, (offset + LIST_ROWS).min(count)),
        };
        ivars.clip_pager.setStringValue(&NSString::from_str(&pager));
        let armed = ivars.clear_armed.get() && count > clipboard::pinned();
        ivars.clip_clear.0.setFillColor(&color(if armed { VOLT } else { GRAPHITE }, 1.0));
        ivars.clip_clear.1.setTextColor(Some(&color(if armed { CARBON } else { CLOUD }, 1.0)));
        ivars.clip_clear.1.setStringValue(if armed { ns_string!("Confirmar") } else { ns_string!("Limpar") });
    }

    /// Lê as janelas abertas (precisa da permissão de Acessibilidade).
    fn draw_windows(&self) {
        let ivars = self.ivars();
        let trusted = permissions::trusted();
        let wins = if trusted { switcher::windows() } else { Vec::new() };
        let texts: Vec<String> = wins.iter().map(|win| win.text()).collect();
        fill(&ivars.win_rows, &texts, "");
        let keys = config::hotkey_of(config::HOT_SWITCH).text();
        self.say(
            WINDOWS,
            &if !trusted {
                "Falta a permissão de Acessibilidade (veja em Ajustes).".to_string()
            } else if wins.is_empty() {
                "Nenhuma janela aberta.".to_string()
            } else if wins.len() > LIST_ROWS {
                format!("Mais {} em {keys} · clique traz a janela para a frente", wins.len() - LIST_ROWS)
            } else {
                format!("Clique traz a janela · {keys} alterna · M minimiza · W fecha")
            },
        );
        ivars.wins.replace(wins);
    }

    fn toggle_row(&self, row: usize) {
        let ivars = self.ivars();
        let index = ivars.offset.get() + row;
        if index >= ivars.checked.borrow().len() {
            return;
        }
        if ivars.mode.get() == APPS {
            return self.open_app(index);
        }
        let on = !ivars.checked.borrow()[index];
        ivars.checked.borrow_mut()[index] = on;
        ivars.st_rows[row].0.setFillColor(&color(if on { VOLT } else { GRAPHITE }, 1.0));
        self.update_foot(None);
    }

    /// Mostra o app escolhido e o que ele deixou em ~/Library, tudo já marcado:
    /// a pessoa confere a lista, desmarca o que quiser e só então manda para a Lixeira.
    fn open_app(&self, index: usize) {
        let ivars = self.ivars();
        let Some((path, size)) = ivars.scan.borrow()[APPS].get(index).map(|i| (i.path.clone(), i.size)) else {
            return;
        };
        let id = NSBundle::bundleWithPath(&NSString::from_str(&path.to_string_lossy()))
            .and_then(|bundle| bundle.bundleIdentifier())
            .map(|id| id.to_string())
            .unwrap_or_default();
        // O identificador é só o que o app declara. Se for da Apple ou se outro app
        // (instalado ou aberto) declara o mesmo, não procura restos por ele.
        // ponytail: não valida a assinatura do app (SecStaticCode); fazer se isso virar produto.
        let id = if id_is_shared(&id, &path) { String::new() } else { id };
        let name = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
        let home = home();
        let (tx, rx) = mpsc::channel();
        // Medir os restos de um app com gigabytes de dados leva minutos; fora da thread principal.
        std::thread::spawn(move || {
            // Vêm marcados o app e os restos achados pelo identificador; os achados só pelo nome
            // (que pode coincidir com o de outro app) ficam para a pessoa marcar.
            let mut items = sys::leftovers(&home, &id, "");
            let by_id = items.len();
            for item in sys::leftovers(&home, "", &name) {
                if !items.iter().any(|known| known.path == item.path) {
                    items.push(item);
                }
            }
            items.insert(0, sys::Item { path, size });
            let _ = tx.send((items, by_id));
        });
        // Quase sempre a resposta vem em milissegundos e a lista abre na hora.
        match rx.recv_timeout(Duration::from_millis(150)) {
            Ok(detail) => self.show_detail(detail),
            Err(_) => {
                ivars.detail_rx.replace(Some(rx));
                self.update_foot(Some("Medindo o que sai junto com o app…"));
            }
        }
    }

    fn show_detail(&self, (items, by_id): (Vec<sys::Item>, usize)) {
        let ivars = self.ivars();
        ivars.detail_rx.take();
        ivars.scan.borrow_mut()[DETAIL] = items;
        ivars.mode.set(DETAIL);
        self.render_storage(None);
        let marks = (0..ivars.scan.borrow()[DETAIL].len()).map(|i| i <= by_id).collect();
        ivars.checked.replace(marks);
        self.draw_rows();
        self.update_foot(None);
    }

    /// O temporizador de 2 s também busca os restos que demoraram a medir.
    fn poll_detail(&self) {
        let result = match self.ivars().detail_rx.borrow().as_ref() {
            Some(rx) => rx.try_recv(),
            None => return,
        };
        match result {
            Ok(detail) => self.show_detail(detail),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.ivars().detail_rx.take();
            }
        }
    }

    /// O temporizador de 2 s da janela busca o resultado da análise.
    fn poll_scan(&self) {
        let ivars = self.ivars();
        let result = match ivars.rx.borrow().as_ref() {
            Some(rx) => rx.try_recv(),
            None => return,
        };
        match result {
            Ok([caches, big, projects, apps]) => {
                ivars.detail_rx.take();
                ivars.scan.replace([caches, big, projects, apps, Vec::new()]);
                ivars.scanned.set(true);
                if ivars.mode.get() == DETAIL {
                    ivars.mode.set(APPS);
                }
            }
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {}
        }
        ivars.rx.take();
        self.render_storage(None);
    }

    /// Mostra a lista do modo atual desde o começo, tudo desmarcado.
    fn render_storage(&self, message: Option<&str>) {
        let ivars = self.ivars();
        let mode = ivars.mode.get();
        for (i, tab) in ivars.st_tabs.iter().enumerate() {
            let on = i == mode || (i == APPS && mode == DETAIL);
            tab.setTextColor(Some(&color(if on { VOLT } else { MUTED }, 1.0)));
        }
        let len = ivars.scan.borrow()[mode].len();
        ivars.checked.replace(vec![false; len]);
        ivars.offset.set(0);
        self.draw_rows();
        self.update_foot(message);
    }

    /// Preenche as linhas com a página atual da lista.
    fn draw_rows(&self) {
        let ivars = self.ivars();
        let mode = ivars.mode.get();
        let offset = ivars.offset.get();
        let home = home();
        let scan = ivars.scan.borrow();
        let checked = ivars.checked.borrow();
        for (i, (mark, name_label, size)) in ivars.st_rows.iter().enumerate() {
            let item = scan[mode].get(offset + i);
            let on = checked.get(offset + i).is_some_and(|on| *on);
            // Na lista de apps a linha abre o detalhe; não há o que marcar.
            mark.setHidden(item.is_none() || mode == APPS);
            mark.setFillColor(&color(if on { VOLT } else { GRAPHITE }, 1.0));
            let (title, bytes) = match item {
                Some(item) => {
                    let name = item.path.file_name().unwrap_or_default().to_string_lossy();
                    let title = match item.path.parent() {
                        Some(folder) if mode == BIG || mode == PROJECTS || mode == DETAIL => match folder.strip_prefix(&home) {
                            Ok(rel) => format!("{name}  —  ~/{}", rel.display()),
                            Err(_) => format!("{name}  —  {}", folder.display()),
                        },
                        _ => name.to_string(),
                    };
                    (title, sys::human(item.size))
                }
                None => Default::default(),
            };
            name_label.setStringValue(&NSString::from_str(&title));
            size.setStringValue(&NSString::from_str(&bytes));
        }
        let len = scan[mode].len();
        let pager = if len > ST_ROWS {
            format!("{}–{} de {len}", offset + 1, (offset + ST_ROWS).min(len))
        } else {
            String::new()
        };
        ivars.st_pager.setStringValue(&NSString::from_str(&pager));
    }

    fn update_foot(&self, message: Option<&str>) {
        let ivars = self.ivars();
        let scan = ivars.scan.borrow();
        let mode = ivars.mode.get();
        let items = &scan[mode];
        let checked: Vec<u64> = ivars
            .checked
            .borrow()
            .iter()
            .zip(items)
            .filter(|(on, _)| **on)
            .map(|(_, item)| item.size)
            .collect();
        let text = if !checked.is_empty() {
            let noun = if checked.len() == 1 { "item" } else { "itens" };
            format!("Selecionado: {} em {} {noun}", sys::human(checked.iter().sum()), checked.len())
        } else if let Some(message) = message {
            message.to_string()
        } else if ivars.rx.borrow().is_some() {
            "Analisando… pode levar um minuto.".to_string()
        } else if !ivars.scanned.get() {
            "Clique em Analisar. Nada é apagado: vai para a Lixeira.".to_string()
        } else if items.is_empty() {
            "Nada grande o bastante por aqui.".to_string()
        } else if mode == APPS {
            "Clique num app para ver o que sai junto com ele.".to_string()
        } else if mode == PROJECTS {
            "O projeto recria estas pastas (npm install, cargo build…).".to_string()
        } else {
            "Marque o que quer mover para a Lixeira.".to_string()
        };
        self.say(STORAGE, &text);
        let on = !checked.is_empty();
        ivars.st_trash.0.setFillColor(&color(if on { VOLT } else { GRAPHITE }, 1.0));
        ivars.st_trash.1.setTextColor(Some(&color(if on { CARBON } else { MUTED }, 1.0)));
    }

    fn select(&self, index: usize) {
        let ivars = self.ivars();
        if index >= ivars.pages.len() {
            return;
        }
        ivars.current.set(index);
        for (i, page) in ivars.pages.iter().enumerate() {
            page.setHidden(i != index);
        }
        ivars.clear_armed.set(false);
        hotkeys::record(None);
        match index {
            HOME => self.say(HOME, "Clique direito no ícone da barra de menus abre o menu."),
            WINDOWS => self.draw_windows(),
            CLIPBOARD => {
                ivars.clip_offset.set(0);
                self.say(CLIPBOARD, &format!("Clique copia · × apaga · {} busca e cola direto", config::hotkey_of(config::HOT_CLIP).text()));
            }
            MEMORY => self.say(MEMORY, "Encerrar pede ao app para fechar, como ⌘Q."),
            LOGIN => {
                ivars.agent_offset.set(0);
                self.set_agents(Vec::new());
                self.say(LOGIN, "Clique liga ou desliga. Nada é apagado; vale no próximo login.");
            }
            SETTINGS => self.say(SETTINGS, concat!("Vupt ", env!("CARGO_PKG_VERSION"), " · nada sai do seu Mac.")),
            _ => {}
        }
        self.sync_toggles();
        self.refresh();
    }

    /// ponytail: roda `vm_stat` e `ps` na thread principal a cada 2 s com o painel aberto;
    /// passar para uma thread se o painel engasgar.
    fn refresh(&self) {
        let ivars = self.ivars();
        let current = ivars.current.get();
        let total = ivars.total_mem;
        let disk_frac = |free: u64, total: u64| (1.0 - free as f64 / total.max(1) as f64).clamp(0.0, 1.0);
        if current == HOME {
            let apps = NSWorkspace::sharedWorkspace()
                .runningApplications()
                .iter()
                .filter(|app| app.activationPolicy() == NSApplicationActivationPolicy::Regular)
                .count();
            let clips = clipboard::count();
            let mem = sys::memory();
            let disk = disk();
            let texts = [
                format!("{clips} {}", if clips == 1 { "item" } else { "itens" }),
                format!("{apps} {}", if apps == 1 { "app aberto" } else { "apps abertos" }),
                disk.map_or("—".to_string(), |(free, total)| {
                    if sys::disk_low(free, total) {
                        format!("Quase cheio · {}", sys::human(free))
                    } else {
                        format!("{} livres", sys::human(free))
                    }
                }),
                mem.as_ref().map_or("—".to_string(), |mem| format!("{} de {}", sys::human(mem.used()), sys::human(total))),
            ];
            let fracs = [
                0.0,
                0.0,
                disk.map_or(0.0, |(free, total)| disk_frac(free, total)),
                mem.map_or(0.0, |mem| (mem.used() as f64 / total.max(1) as f64).min(1.0)),
            ];
            for ((tile, text), frac) in ivars.tiles.iter().zip(texts).zip(fracs) {
                tile.value.setStringValue(&NSString::from_str(&text));
                tile.bar.setFrameSize(NSSize::new((TILE_W - 28.0) * frac, 4.0));
            }
            let mut recent = clipboard::recent(clipboard::pinned(), RECENT);
            if recent.is_empty() {
                recent.push((0, "Copie algo e ele aparece aqui.".to_string()));
            }
            fill_clips(&ivars.recent, recent, "");
        }
        if current == CLIPBOARD {
            self.draw_clips();
        }
        if current == STORAGE {
            if let Some((free, total)) = disk() {
                ivars.st_bar.setFrameSize(NSSize::new(BAR_W * disk_frac(free, total), 8.0));
                ivars.st_head.setStringValue(&NSString::from_str(&format!(
                    "{} livres de {}{}",
                    sys::human(free),
                    sys::human(total),
                    if sys::disk_low(free, total) { " · disco quase cheio" } else { "" }
                )));
            }
        }
        if current == MEMORY {
            match sys::memory() {
                Some(mem) => {
                    let frac = (mem.used() as f64 / total.max(1) as f64).min(1.0);
                    ivars.bar.setFrameSize(NSSize::new(BAR_W * frac, 8.0));
                    let texts = [
                        format!("{} de {} em uso", sys::human(mem.used()), sys::human(total)),
                        format!("Apps {}  ·  Residente {}", sys::human(mem.app), sys::human(mem.wired)),
                        format!(
                            "Comprimida {}  ·  Disponível {}",
                            sys::human(mem.compressed),
                            sys::human(total.saturating_sub(mem.used()))
                        ),
                    ];
                    for (label, text) in [&ivars.mem_head, &ivars.mem_stats[0], &ivars.mem_stats[1]].iter().zip(texts) {
                        label.setStringValue(&NSString::from_str(&text));
                    }
                }
                None => ivars.mem_head.setStringValue(ns_string!("Não foi possível ler a memória")),
            }
            let procs = sys::top_processes(ROWS);
            for (i, row) in ivars.rows.iter().enumerate() {
                let proc = procs.get(i);
                let texts = match proc {
                    Some(p) => [p.name.clone(), sys::human(p.rss), format!("{} %", p.cpu.replace('.', ","))],
                    None => Default::default(),
                };
                for (label, text) in row.labels.iter().zip(texts) {
                    label.setStringValue(&NSString::from_str(&text));
                }
                row.quit.setHidden(proc.is_none_or(|p| app_of(p.pid).is_none()));
            }
            ivars.procs.replace(procs);
        }
    }
}

/// Como `fill`, guardando no `tag` do texto a identidade do item: é por ela que o clique confere.
fn fill_clips(rows: &[Row], clips: Vec<(u64, String)>, side: &str) {
    let (ids, texts): (Vec<u64>, Vec<String>) = clips.into_iter().unzip();
    fill(rows, &texts, side);
    for (row, id) in rows.iter().zip(ids) {
        row.main.setTag(id as isize);
    }
}

/// Põe os textos nas linhas e esconde as que sobram.
fn fill(rows: &[Row], texts: &[String], side: &str) {
    for (i, row) in rows.iter().enumerate() {
        let text = texts.get(i);
        row.cell.setHidden(text.is_none());
        row.main.setStringValue(&NSString::from_str(text.map_or("", |t| t.as_str())));
        row.side.setStringValue(&NSString::from_str(side));
    }
}

/// O processo é um app com ícone no Dock (e não o próprio Vupt)? Só esses têm "Encerrar".
fn app_of(pid: i32) -> Option<Retained<NSRunningApplication>> {
    NSRunningApplication::runningApplicationWithProcessIdentifier(pid).filter(|app| {
        pid != std::process::id() as i32 && app.activationPolicy() == NSApplicationActivationPolicy::Regular
    })
}

/// O pedido de encerrar veio do sistema (logout, reiniciar, desligar)? Nesses casos o evento
/// "quit" traz o motivo em 'why?'; o ⌘Q e o "Encerrar" do Dock não trazem.
fn system_is_quitting() -> bool {
    // SAFETY: mensagens simples a objetos do Foundation; ponteiros nulos são checados.
    unsafe {
        let manager: *mut AnyObject = msg_send![objc2::class!(NSAppleEventManager), sharedAppleEventManager];
        if manager.is_null() {
            return false;
        }
        let event: *mut AnyObject = msg_send![manager, currentAppleEvent];
        if event.is_null() {
            return false;
        }
        let why: *mut AnyObject = msg_send![event, attributeDescriptorForKeyword: 0x7768_793Fu32];
        !why.is_null()
    }
}

/// (livre, total) do disco de sistema.
/// ponytail: não soma o espaço "removível" que o Finder conta como disponível.
fn disk() -> Option<(u64, u64)> {
    let attrs = NSFileManager::defaultManager().attributesOfFileSystemForPath_error(ns_string!("/")).ok()?;
    let bytes = |key: &NSString| Some(attrs.objectForKey(key)?.downcast::<NSNumber>().ok()?.unsignedLongLongValue());
    Some((bytes(unsafe { NSFileSystemFreeSize })?, bytes(unsafe { NSFileSystemSize })?))
}

/// Outro app, além do que está em `path`, usa este identificador?
fn id_is_shared(id: &str, path: &Path) -> bool {
    if id.is_empty() {
        return false;
    }
    let workspace = NSWorkspace::sharedWorkspace();
    let ns_id = NSString::from_str(id);
    let other = |url: Option<Retained<NSURL>>| {
        url.and_then(|url| url.path()).is_some_and(|p| Path::new(&p.to_string()) != path)
    };
    workspace.URLsForApplicationsWithBundleIdentifier(&ns_id).iter().any(|url| other(Some(url)))
        || workspace.runningApplications().iter().any(|app| {
            app.bundleIdentifier().is_some_and(|running| running.to_string().eq_ignore_ascii_case(id)) && other(app.bundleURL())
        })
}

fn is_running(path: &Path) -> bool {
    NSWorkspace::sharedWorkspace().runningApplications().iter().any(|app| {
        app.bundleURL().and_then(|url| url.path()).is_some_and(|p| Path::new(&p.to_string()) == path)
    })
}

fn home() -> PathBuf {
    PathBuf::from(NSHomeDirectory().to_string())
}

pub(crate) fn color(hex: u32, alpha: f64) -> Retained<NSColor> {
    let channel = |shift: u32| ((hex >> shift) & 0xFF) as f64 / 255.0;
    NSColor::colorWithSRGBRed_green_blue_alpha(channel(16), channel(8), channel(0), alpha)
}

/// AppKit conta o y de baixo para cima; aqui o y vem do topo de um pai com altura `parent_h`.
fn rect(parent_h: f64, x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, parent_h - y - h), NSSize::new(w, h))
}

fn label(mtm: MainThreadMarker, text: &str, size: f64, bold: bool, hex: u32, frame: NSRect) -> Retained<NSTextField> {
    let label = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    label.setFrame(frame);
    label.setTextColor(Some(&color(hex, 1.0)));
    let font = if bold { NSFont::boldSystemFontOfSize(size) } else { NSFont::systemFontOfSize(size) };
    label.setFont(Some(&font));
    label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    label
}

fn boxed(mtm: MainThreadMarker, frame: NSRect, fill: &NSColor, radius: f64) -> Retained<NSBox> {
    let cell = NSBox::initWithFrame(mtm.alloc(), frame);
    cell.setBoxType(NSBoxType::Custom);
    cell.setTitlePosition(NSTitlePosition::NoTitle);
    cell.setBorderWidth(0.0);
    cell.setCornerRadius(radius);
    cell.setContentViewMargins(NSSize::new(0.0, 0.0));
    cell.setFillColor(fill);
    cell
}

/// Os SVGs do kit usam `currentColor`; como imagem-modelo, a cor vem do tint.
fn icon(mtm: MainThreadMarker, svg: &[u8], hex: u32, frame: NSRect) -> Retained<NSImageView> {
    let view = match NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(svg)) {
        Some(image) => {
            image.setTemplate(true);
            NSImageView::imageViewWithImage(&image, mtm)
        }
        None => NSImageView::initWithFrame(mtm.alloc(), frame),
    };
    view.setFrame(frame);
    view.setContentTintColor(Some(&color(hex, 1.0)));
    view
}

/// Fundo dos painéis: desfoque nativo com o Carbon por cima, acompanhando o tamanho da janela.
pub(crate) fn frost(mtm: MainThreadMarker, panel: &NSPanel) {
    let content = panel.contentView().expect("painel sem contentView");
    let full = content.bounds();
    let mut layers: Vec<Retained<NSView>> = Vec::new();
    if std::env::var_os("VUPT_SNAPSHOT").is_some() {
        // O desfoque não sai na imagem de conferência; fundo liso no lugar.
        layers.push(Retained::into_super(boxed(mtm, full, &color(CARBON, 1.0), 0.0)));
    } else {
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        let blur = NSVisualEffectView::initWithFrame(mtm.alloc(), full);
        blur.setMaterial(NSVisualEffectMaterial::HUDWindow);
        blur.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        blur.setState(NSVisualEffectState::Active);
        layers.push(Retained::into_super(blur));
        layers.push(Retained::into_super(boxed(mtm, full, &color(CARBON, 0.82), 0.0)));
    }
    for layer in layers {
        layer.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
        content.addSubview(&layer);
    }
}

/// Botão da marca: fundo arredondado com o texto no meio. O clique vem de um `click` por cima.
fn pill(mtm: MainThreadMarker, frame: NSRect, text: &str, fill: u32, ink: u32) -> (Retained<NSBox>, Retained<NSTextField>) {
    let (w, h) = (frame.size.width, frame.size.height);
    let cell = boxed(mtm, frame, &color(fill, 1.0), 8.0);
    let title = label(mtm, text, 13.0, true, ink, rect(h, 0.0, (h - 17.0) / 2.0, w, 17.0));
    title.setAlignment(NSTextAlignment::Center);
    cell.addSubview(&title);
    (cell, title)
}

/// Botão invisível por cima de uma área clicável; o título fica para o VoiceOver.
fn click(mtm: MainThreadMarker, frame: NSRect, title: &str, section: usize) -> Retained<NSButton> {
    let button = NSButton::initWithFrame(mtm.alloc(), frame);
    button.setTitle(&NSString::from_str(title));
    button.setBordered(false);
    button.setTransparent(true);
    button.setTag(section as isize);
    button
}

/// Lista de linhas clicáveis, uma embaixo da outra. A tag do botão é o número da linha.
#[allow(clippy::too_many_arguments)]
fn rows(
    mtm: MainThreadMarker,
    page: &NSView,
    top: f64,
    count: usize,
    h: f64,
    side_w: f64,
    title: &str,
    action: Sel,
    actions: &mut Vec<(Retained<NSButton>, Sel)>,
) -> Vec<Row> {
    (0..count)
        .map(|r| {
            let frame = rect(H, PAD, top + r as f64 * (h + 6.0), BAR_W, h);
            let cell = boxed(mtm, frame, &color(GRAPHITE, 1.0), 8.0);
            let main = label(mtm, "", 13.0, false, CLOUD, rect(h, 12.0, (h - 17.0) / 2.0, BAR_W - 28.0 - side_w, 17.0));
            main.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            let side = label(mtm, "", 12.0, false, MUTED, rect(h, BAR_W - 12.0 - side_w, (h - 16.0) / 2.0, side_w, 16.0));
            side.setAlignment(NSTextAlignment::Right);
            cell.addSubview(&main);
            cell.addSubview(&side);
            page.addSubview(&cell);
            let button = click(mtm, frame, title, r);
            page.addSubview(&button);
            actions.push((button, action));
            Row { cell, main, side }
        })
        .collect()
}

/// Monta o painel inteiro. Só roda na primeira vez que ele é pedido: são ~10 MB de telas.
fn build(mtm: MainThreadMarker, menu: &NSMenu, app: &NSApplication, item: &NSStatusItem) -> Retained<Controller> {
    let snapshot = std::env::var_os("VUPT_SNAPSHOT").is_some();
    let style = NSWindowStyleMask::Titled | NSWindowStyleMask::FullSizeContentView;
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        mtm.alloc(),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(W, H)),
        style,
        NSBackingStoreType::Buffered,
        !snapshot, // só cria a superfície de vídeo quando a janela aparece (a conferência desenha sem mostrar)
    );
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setTitle(ns_string!("Vupt"));
    panel.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    panel.setTitlebarAppearsTransparent(true);
    panel.setFloatingPanel(true);
    panel.setHidesOnDeactivate(false);
    // Sem isto o painel fica preso à área de trabalho e não aparece sobre um app em tela cheia.
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    panel.setMovable(false);
    for kind in [NSWindowButton::CloseButton, NSWindowButton::MiniaturizeButton, NSWindowButton::ZoomButton] {
        if let Some(button) = panel.standardWindowButton(kind) {
            button.setHidden(true);
        }
    }
    panel.setAppearance(NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }).as_deref());
    frost(mtm, &panel);
    let content = panel.contentView().expect("painel sem contentView");
    let full = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(W, H));
    let mut actions: Vec<(Retained<NSButton>, Sel)> = Vec::new();

    // Esc fecha o painel.
    let esc = click(mtm, NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)), "Fechar", 0);
    esc.setKeyEquivalent(ns_string!("\u{1b}"));
    content.addSubview(&esc);
    actions.push((esc, sel!(hide:)));

    let mut pages = Vec::new();
    let mut foots = Vec::new();
    let mut tiles = Vec::new();
    let (mut recent, mut toggles, mut win_rows, mut clip_rows, mut set_rows) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut agent_rows, mut clip_pins) = (Vec::new(), Vec::new());
    let agent_pager = label(mtm, "", 12.0, false, MUTED, rect(H, PAD, 558.0, 260.0, 16.0));
    let mut proc_rows = Vec::new();
    let mut st_tabs = Vec::new();
    let mut st_rows = Vec::new();
    let top = 60.0;
    let mem_head = label(mtm, "", 13.0, false, CLOUD, rect(H, PAD, top, BAR_W, 18.0));
    let mem_stats = [
        label(mtm, "", 12.0, false, MUTED, rect(H, PAD, top + 42.0, BAR_W, 16.0)),
        label(mtm, "", 12.0, false, MUTED, rect(H, PAD, top + 60.0, BAR_W, 16.0)),
    ];
    let bar = boxed(mtm, rect(H, PAD, top + 24.0, 0.0, 8.0), &color(VOLT, 1.0), 4.0);
    let st_head = label(mtm, "", 13.0, false, CLOUD, rect(H, PAD, top, BAR_W, 18.0));
    let st_bar = boxed(mtm, rect(H, PAD, top + 24.0, 0.0, 8.0), &color(VOLT, 1.0), 4.0);
    let st_pager = label(mtm, "", 11.0, false, MUTED, rect(H, PAD + 226.0, 108.0, 82.0, 14.0));
    st_pager.setAlignment(NSTextAlignment::Right);
    let trash_frame = rect(H, PAD, 548.0, BAR_W, 36.0);
    let st_trash = pill(mtm, trash_frame, "Mover para a Lixeira", GRAPHITE, MUTED);
    let clip_pager = label(mtm, "", 12.0, false, MUTED, rect(H, PAD, 558.0, 200.0, 16.0));
    let clear_frame = rect(H, W - PAD - 92.0, 14.0, 92.0, 28.0);
    let clip_clear = pill(mtm, clear_frame, "Limpar", GRAPHITE, CLOUD);

    for (i, (name, _)) in SECTIONS.iter().enumerate() {
        let page = NSView::initWithFrame(mtm.alloc(), full);
        if i == HOME {
            page.addSubview(&icon(mtm, include_bytes!("../brand/logos/wordmark-dark.svg"), CLOUD, rect(H, PAD, 14.0, 72.0, 34.0)));
            let gear = rect(H, W - PAD - 32.0, 15.0, 32.0, 32.0);
            let cell = boxed(mtm, gear, &color(GRAPHITE, 1.0), 8.0);
            cell.addSubview(&icon(mtm, SECTIONS[SETTINGS].1, CLOUD, rect(32.0, 8.0, 8.0, 16.0, 16.0)));
            page.addSubview(&cell);
            let button = click(mtm, gear, "Ajustes", SETTINGS);
            page.addSubview(&button);
            actions.push((button, sel!(navigate:)));

            for (n, section) in TILES.iter().enumerate() {
                let frame = rect(
                    H,
                    PAD + (n % 2) as f64 * (TILE_W + 12.0),
                    62.0 + (n / 2) as f64 * (TILE_H + 12.0),
                    TILE_W,
                    TILE_H,
                );
                let tile = boxed(mtm, frame, &color(GRAPHITE, 1.0), 14.0);
                tile.addSubview(&icon(mtm, SECTIONS[*section].1, VOLT, rect(TILE_H, 14.0, 14.0, 20.0, 20.0)));
                let hint = label(mtm, "", 11.0, false, MUTED, rect(TILE_H, TILE_W - 84.0, 17.0, 70.0, 14.0));
                hint.setAlignment(NSTextAlignment::Right);
                tile.addSubview(&hint);
                tile.addSubview(&label(mtm, SECTIONS[*section].0, 14.0, true, CLOUD, rect(TILE_H, 14.0, 42.0, TILE_W - 28.0, 18.0)));
                let value = label(mtm, "", 12.0, false, MUTED, rect(TILE_H, 14.0, 62.0, TILE_W - 28.0, 16.0));
                tile.addSubview(&value);
                let fill = boxed(mtm, rect(TILE_H, 14.0, 84.0, 0.0, 4.0), &color(VOLT, 1.0), 2.0);
                if n >= 2 {
                    tile.addSubview(&boxed(mtm, rect(TILE_H, 14.0, 84.0, TILE_W - 28.0, 4.0), &color(CARBON, 1.0), 2.0));
                    tile.addSubview(&fill);
                }
                page.addSubview(&tile);
                let button = click(mtm, frame, SECTIONS[*section].0, *section);
                page.addSubview(&button);
                actions.push((button, sel!(navigate:)));
                tiles.push(Tile { hint, value, bar: fill });
            }

            page.addSubview(&label(mtm, "Copiados há pouco", 12.0, true, MUTED, rect(H, PAD, 290.0, 200.0, 16.0)));
            let all = rect(H, W - PAD - 80.0, 290.0, 80.0, 16.0);
            let more = label(mtm, "Ver tudo ›", 12.0, true, VOLT, all);
            more.setAlignment(NSTextAlignment::Right);
            page.addSubview(&more);
            let button = click(mtm, all, "Ver todo o histórico", CLIPBOARD);
            page.addSubview(&button);
            actions.push((button, sel!(navigate:)));
            recent = rows(mtm, &page, 314.0, RECENT, 34.0, 0.0, "Copiar item", sel!(recentCopy:), &mut actions);

            let toggle_w = (BAR_W - 24.0) / 4.0;
            for (n, (title, state, tag)) in [("Clipboard", "", Q_PAUSE), ("Acordado", "", Q_AWAKE), ("Dock", "", Q_DOCK), ("Encerrar", "Sair", Q_QUIT)].iter().enumerate() {
                let frame = rect(H, PAD + n as f64 * (toggle_w + 8.0), 522.0, toggle_w, 56.0);
                let cell = boxed(mtm, frame, &color(GRAPHITE, 1.0), 12.0);
                let main = label(mtm, title, 12.0, true, CLOUD, rect(56.0, 9.0, 11.0, toggle_w - 14.0, 16.0));
                let side = label(mtm, state, 11.0, false, MUTED, rect(56.0, 9.0, 30.0, toggle_w - 14.0, 14.0));
                cell.addSubview(&main);
                cell.addSubview(&side);
                page.addSubview(&cell);
                let button = click(mtm, frame, title, *tag);
                page.addSubview(&button);
                actions.push((button, sel!(quick:)));
                if n < 3 {
                    toggles.push(Row { cell, main, side });
                }
            }
        } else {
            let back = rect(H, PAD, 14.0, 28.0, 28.0);
            page.addSubview(&pill(mtm, back, "‹", GRAPHITE, CLOUD).0);
            let button = click(mtm, back, "Voltar", HOME);
            page.addSubview(&button);
            actions.push((button, sel!(navigate:)));
            page.addSubview(&label(mtm, name, 17.0, true, CLOUD, rect(H, PAD + 38.0, 17.0, 190.0, 22.0)));
        }
        if i == WINDOWS {
            win_rows = rows(mtm, &page, top, LIST_ROWS, 34.0, 0.0, "Trazer a janela para a frente", sel!(winFocus:), &mut actions);
        }
        if i == CLIPBOARD {
            page.addSubview(&clip_clear.0);
            let button = click(mtm, clear_frame, "Limpar o histórico", 0);
            page.addSubview(&button);
            actions.push((button, sel!(clipClear:)));
            clip_rows = rows(mtm, &page, top, LIST_ROWS, 34.0, 64.0, "Copiar item", sel!(clipCopy:), &mut actions);
            for (r, row) in clip_rows.iter().enumerate() {
                let pin = label(mtm, "", 12.0, false, MUTED, rect(34.0, BAR_W - 80.0, 9.0, 44.0, 16.0));
                pin.setAlignment(NSTextAlignment::Right);
                row.cell.addSubview(&pin);
                clip_pins.push(pin);
                // À direita da linha: "fixar" e, na ponta, o "×".
                for (title, x, w, action) in [("Fixar ou soltar item", 84.0, 52.0, sel!(clipPin:)), ("Apagar item", 32.0, 32.0, sel!(clipDelete:))] {
                    let button = click(mtm, rect(H, W - PAD - x, top + r as f64 * 40.0, w, 34.0), title, r);
                    page.addSubview(&button);
                    actions.push((button, action));
                }
            }
            page.addSubview(&clip_pager);
            for (n, text) in ["‹", "›"].iter().enumerate() {
                let frame = rect(H, W - PAD - 60.0 + n as f64 * 32.0, 554.0, 28.0, 24.0);
                page.addSubview(&pill(mtm, frame, text, GRAPHITE, CLOUD).0);
                let button = click(mtm, frame, if n == 0 { "Página anterior" } else { "Próxima página" }, n);
                page.addSubview(&button);
                actions.push((button, sel!(clipPage:)));
            }
        }
        if i == STORAGE {
            let scan_frame = rect(H, W - PAD - 92.0, 14.0, 92.0, 28.0);
            page.addSubview(&pill(mtm, scan_frame, "Analisar", VOLT, CARBON).0);
            let button = click(mtm, scan_frame, "Analisar", 0);
            page.addSubview(&button);
            actions.push((button, sel!(scan:)));
            page.addSubview(&st_head);
            page.addSubview(&boxed(mtm, rect(H, PAD, top + 24.0, BAR_W, 8.0), &color(GRAPHITE, 1.0), 4.0));
            page.addSubview(&st_bar);
            for (m, (text, x, w)) in ST_MODES.iter().enumerate() {
                let frame = rect(H, PAD + x, 106.0, *w, 18.0);
                let tab = label(mtm, text, 12.0, true, MUTED, frame);
                page.addSubview(&tab);
                st_tabs.push(tab);
                let button = click(mtm, frame, text, m);
                page.addSubview(&button);
                actions.push((button, sel!(storageMode:)));
            }
            page.addSubview(&st_pager);
            for (n, text) in ["‹", "›"].iter().enumerate() {
                let frame = rect(H, PAD + BAR_W - 52.0 + n as f64 * 28.0, 103.0, 24.0, 22.0);
                page.addSubview(&pill(mtm, frame, text, GRAPHITE, CLOUD).0);
                let button = click(mtm, frame, if n == 0 { "Página anterior" } else { "Próxima página" }, n);
                page.addSubview(&button);
                actions.push((button, sel!(page:)));
            }
            for r in 0..ST_ROWS {
                let y = 138.0 + r as f64 * 33.0;
                let mark = boxed(mtm, rect(H, PAD, y + 2.0, 16.0, 16.0), &color(GRAPHITE, 1.0), 4.0);
                let name = label(mtm, "", 13.0, false, CLOUD, rect(H, PAD + 26.0, y + 1.0, BAR_W - 104.0, 18.0));
                name.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
                let size = label(mtm, "", 12.0, false, MUTED, rect(H, PAD + BAR_W - 74.0, y + 2.0, 74.0, 16.0));
                size.setAlignment(NSTextAlignment::Right);
                for view in [&*mark as &NSView, &name, &size] {
                    page.addSubview(view);
                }
                let button = click(mtm, rect(H, PAD, y - 4.0, BAR_W, 28.0), "Marcar linha", r);
                page.addSubview(&button);
                actions.push((button, sel!(toggle:)));
                st_rows.push((mark, name, size));
            }
            page.addSubview(&st_trash.0);
            let button = click(mtm, trash_frame, "Mover para a Lixeira", 0);
            page.addSubview(&button);
            actions.push((button, sel!(trash:)));
        }
        if i == MEMORY {
            page.addSubview(&mem_head);
            page.addSubview(&boxed(mtm, rect(H, PAD, top + 24.0, BAR_W, 8.0), &color(GRAPHITE, 1.0), 4.0));
            page.addSubview(&bar);
            page.addSubview(&mem_stats[0]);
            page.addSubview(&mem_stats[1]);
            page.addSubview(&label(mtm, "Maiores processos", 12.0, true, MUTED, rect(H, PAD, 156.0, 150.0, 16.0)));
            for (text, x) in [("Memória", 150.0), ("CPU", 222.0)] {
                let head = label(mtm, text, 11.0, false, MUTED, rect(H, PAD + x, 157.0, 64.0, 14.0));
                head.setAlignment(NSTextAlignment::Right);
                page.addSubview(&head);
            }
            for r in 0..ROWS {
                let y = 182.0 + r as f64 * 30.0;
                let name = label(mtm, "", 13.0, false, CLOUD, rect(H, PAD, y, 146.0, 18.0));
                let mem = label(mtm, "", 13.0, false, CLOUD, rect(H, PAD + 150.0, y, 64.0, 18.0));
                let cpu = label(mtm, "", 12.0, false, MUTED, rect(H, PAD + 222.0, y + 1.0, 64.0, 16.0));
                mem.setAlignment(NSTextAlignment::Right);
                cpu.setAlignment(NSTextAlignment::Right);
                for view in [&name, &mem, &cpu] {
                    page.addSubview(view);
                }
                let frame = rect(H, PAD + BAR_W - 70.0, y - 2.0, 70.0, 22.0);
                let quit = boxed(mtm, frame, &color(GRAPHITE, 1.0), 6.0);
                let text = label(mtm, "Encerrar", 11.0, true, CLOUD, rect(22.0, 0.0, 4.0, 70.0, 14.0));
                text.setAlignment(NSTextAlignment::Center);
                quit.addSubview(&text);
                quit.setHidden(true);
                page.addSubview(&quit);
                let button = click(mtm, frame, "Encerrar o app", r);
                page.addSubview(&button);
                actions.push((button, sel!(procQuit:)));
                proc_rows.push(ProcRow { labels: [name, mem, cpu], quit });
            }
        }
        if i == LOGIN {
            let pane = rect(H, W - PAD - 140.0, 14.0, 140.0, 28.0);
            page.addSubview(&pill(mtm, pane, "Ajustes do Sistema", GRAPHITE, CLOUD).0);
            let button = click(mtm, pane, "Abrir os Itens de Início nos Ajustes do Sistema", Q_LOGIN_PANE);
            page.addSubview(&button);
            actions.push((button, sel!(quick:)));
            agent_rows = rows(mtm, &page, top, AGENT_ROWS, 28.0, 70.0, "Ligar ou desligar", sel!(agentToggle:), &mut actions);
            page.addSubview(&agent_pager);
            let more = rect(H, PAD + 150.0, 554.0, 130.0, 24.0);
            page.addSubview(&pill(mtm, more, "Incluir apps", GRAPHITE, CLOUD).0);
            let button = click(mtm, more, "Listar também os apps de Abrir ao iniciar sessão", Q_LOGIN_APPS);
            page.addSubview(&button);
            actions.push((button, sel!(quick:)));
            for (n, text) in ["‹", "›"].iter().enumerate() {
                let frame = rect(H, W - PAD - 60.0 + n as f64 * 32.0, 554.0, 28.0, 24.0);
                page.addSubview(&pill(mtm, frame, text, GRAPHITE, CLOUD).0);
                let button = click(mtm, frame, if n == 0 { "Página anterior" } else { "Próxima página" }, n);
                page.addSubview(&button);
                actions.push((button, sel!(agentPage:)));
            }
        }
        if i == SETTINGS {
            set_rows = rows(mtm, &page, top, SETTINGS_ROWS.len(), 30.0, 130.0, "Ajuste", sel!(quick:), &mut actions);
            for (row, title) in set_rows.iter().zip(SETTINGS_ROWS) {
                row.main.setStringValue(&NSString::from_str(title));
            }
            let note = "Janelas: ⌃⌥← e ⌃⌥→ metade da tela, ⌃⌥↑ tela toda, ⌃⌥↓ outro monitor.\nHistórico: ↩ cola, ⌘1–9 cola direto, ⌘P fixa, ⌘⌫ apaga.\nAlternador: ←/→ navega, M minimiza, W fecha, Q encerra o app.\n\n⌘Q tira o Vupt do Dock; ele segue na barra de menus. O resto fica no config.toml e vale ao reabrir.";
            let note = label(mtm, note, 12.0, false, MUTED, rect(H, PAD, top + SETTINGS_ROWS.len() as f64 * 36.0 + 4.0, BAR_W, 140.0));
            note.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
            page.addSubview(&note);
        }
        let foot = label(mtm, "", 11.0, false, MUTED, rect(H, PAD, 594.0, BAR_W, 14.0));
        foot.setAlignment(NSTextAlignment::Center);
        page.addSubview(&foot);
        foots.push(foot);
        content.addSubview(&page);
        pages.push(page);
    }

    let this = mtm.alloc::<Controller>().set_ivars(Ivars {
        panel,
        item: item.retain(),
        menu: menu.retain(),
        pages,
        foots,
        tiles,
        recent,
        toggles,
        win_rows,
        wins: RefCell::new(Vec::new()),
        clip_rows,
        clip_pins,
        clip_offset: Cell::new(0),
        clip_pager,
        clip_clear,
        clear_armed: Cell::new(false),
        set_rows,
        agent_rows,
        agents: RefCell::new(Vec::new()),
        agent_offset: Cell::new(0),
        agent_pager,
        login_rx: RefCell::default(),
        mem_head,
        mem_stats,
        bar,
        rows: proc_rows,
        procs: RefCell::new(Vec::new()),
        timer: RefCell::new(None),
        current: Cell::new(HOME),
        total_mem: NSProcessInfo::processInfo().physicalMemory(),
        closed_at: Cell::new(None),
        really_quit: Cell::new(false),
        st_head,
        st_bar,
        st_tabs,
        st_rows,
        checked: RefCell::new(Vec::new()),
        offset: Cell::new(0),
        st_pager,
        st_trash,
        scan: RefCell::new(Default::default()),
        scanned: Cell::new(false),
        mode: Cell::new(0),
        rx: RefCell::new(None),
        detail_rx: RefCell::new(None),
    });
    let controller: Retained<Controller> = unsafe { msg_send![super(this), init] };
    for (button, action) in &actions {
        unsafe {
            button.setTarget(Some(&controller));
            button.setAction(Some(*action));
        }
    }
    controller.ivars().panel.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    app.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    controller.render_storage(None);

    controller
}


thread_local! {
    static STUB: OnceCell<Retained<Stub>> = const { OnceCell::new() };
}

struct StubIvars {
    item: Retained<NSStatusItem>,
    menu: Retained<NSMenu>,
}

define_class!(
    // SAFETY: NSObject não tem exigências de subclasse e Stub não implementa Drop.
    /// Fica no lugar do painel até ele ser pedido: recebe o clique no ícone e a reabertura
    /// do app, monta o painel e repassa.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "VuptStub"]
    #[ivars = StubIvars]
    struct Stub;

    unsafe impl NSObjectProtocol for Stub {}

    unsafe impl NSApplicationDelegate for Stub {
        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn reopen(&self, app: &NSApplication, visible: bool) -> bool {
            unsafe { msg_send![&*controller(), applicationShouldHandleReopen: app, hasVisibleWindows: visible] }
        }

        /// Sem isto, ⌘Q antes de o painel existir encerraria o Vupt de verdade.
        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, app: &NSApplication) -> NSApplicationTerminateReply {
            unsafe { msg_send![&*controller(), applicationShouldTerminate: app] }
        }
    }

    impl Stub {
        #[unsafe(method(statusClicked:))]
        fn status_clicked(&self, sender: Option<&AnyObject>) {
            let _: () = unsafe { msg_send![&*controller(), statusClicked: sender] };
        }

        /// Disco quase cheio vira um "!" ao lado do ícone da barra, com o espaço livre na dica.
        #[unsafe(method(diskCheck:))]
        fn disk_check(&self, _timer: Option<&AnyObject>) {
            let Some(button) = self.ivars().item.button(self.mtm()).filter(|button| button.image().is_some()) else {
                return;
            };
            let low = disk().filter(|(free, total)| sys::disk_low(*free, *total));
            button.setTitle(if low.is_some() { ns_string!("!") } else { ns_string!("") });
            button.setImagePosition(if low.is_some() { NSCellImagePosition::ImageLeft } else { NSCellImagePosition::ImageOnly });
            let tip = low.map(|(free, _)| NSString::from_str(&format!("Disco quase cheio: {} livres", sys::human(free))));
            button.setToolTip(tip.as_deref());
        }

        /// "Sair do Vupt" antes de o painel existir.
        #[unsafe(method(reallyQuit:))]
        fn really_quit(&self, _sender: Option<&AnyObject>) {
            controller().quick_action(Q_QUIT);
        }
    }
);

/// O painel, montado na primeira vez que alguém precisa dele.
fn controller() -> Retained<Controller> {
    CONTROLLER.with(|c| {
        c.get_or_init(|| {
            let stub = STUB.with(|s| s.get().expect("window::init roda antes").clone());
            let mtm = stub.mtm();
            build(mtm, &stub.ivars().menu, &NSApplication::sharedApplication(mtm), &stub.ivars().item)
        })
        .clone()
    })
}

pub fn init(mtm: MainThreadMarker, menu: &NSMenu, app: &NSApplication, item: &NSStatusItem) {
    let this = mtm.alloc::<Stub>().set_ivars(StubIvars { item: item.retain(), menu: menu.retain() });
    let stub: Retained<Stub> = unsafe { msg_send![super(this), init] };
    app.setDelegate(Some(ProtocolObject::from_ref(&*stub)));

    // O ícone da barra: clique abre o painel, clique direito abre o menu.
    if let Some(button) = item.button(mtm) {
        unsafe {
            button.setTarget(Some(&stub));
            button.setAction(Some(sel!(statusClicked:)));
        }
        button.sendActionOn(NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp);
    }

    // Menu do app (aparece enquanto ele está no Dock): é ele que dá o ⌘Q.
    let entry = |title: &NSString, action: Sel, key: &NSString| unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(mtm.alloc(), title, Some(action), key)
    };
    let app_menu = NSMenu::new(mtm);
    app_menu.addItem(&entry(ns_string!("Fechar (continua na barra de menus)"), sel!(terminate:), ns_string!("q")));
    let quit = entry(ns_string!("Sair do Vupt"), sel!(reallyQuit:), ns_string!("q"));
    quit.setKeyEquivalentModifierMask(NSEventModifierFlags::Command | NSEventModifierFlags::Option);
    app_menu.addItem(&quit);
    let holder = NSMenuItem::new(mtm);
    holder.setSubmenu(Some(&app_menu));
    let main_menu = NSMenu::new(mtm);
    main_menu.addItem(&holder);
    app.setMainMenu(Some(&main_menu));

    let open = entry(ns_string!("Abrir o Vupt"), sel!(statusClicked:), ns_string!(""));
    unsafe { open.setTarget(Some(&stub)) };
    menu.addItem(&open);
    menu.addItem(&NSMenuItem::separatorItem(mtm));

    // Uma leitura do espaço livre a cada 10 minutos (e uma agora): não chega a pesar.
    let timer = unsafe {
        NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(600.0, &stub, sel!(diskCheck:), None, true)
    };
    timer.fire();

    STUB.with(|s| s.set(stub).ok());
}

/// Põe ou tira o Vupt do Dock e guarda a escolha: ela vale também depois de reiniciar.
fn set_dock(app: &NSApplication, on: bool) {
    NSUserDefaults::standardUserDefaults().setBool_forKey(!on, ns_string!("foraDoDock"));
    app.setActivationPolicy(if on {
        NSApplicationActivationPolicy::Regular
    } else {
        NSApplicationActivationPolicy::Accessory
    });
}

pub fn show() {
    controller().show();
}

/// Abre direto no Armazenamento: a limpeza é sempre escolhida na lista.
pub fn show_storage() {
    let c = controller();
    c.show();
    c.select(STORAGE);
}

/// Do event tap: a tecla apertada enquanto o painel esperava um atalho novo.
pub fn hotkey_pressed(which: usize, new: Option<config::Hotkey>) {
    controller().hotkey_pressed(which, new);
}

/// Só para conferir o layout sem permissão de gravação de tela:
/// `VUPT_SNAPSHOT=<pasta> vupt` grava um PNG por página (e os modos do Armazenamento) e sai.
pub fn snapshot(dir: &str) {
    {
        let c = &controller();
        let ivars = c.ivars();
        let Some(view) = ivars.panel.contentView() else { return };
        let save_view = |view: &NSView, name: &str| {
            let Some(rep) = view.bitmapImageRepForCachingDisplayInRect(view.bounds()) else { return };
            view.cacheDisplayInRect_toBitmapImageRep(view.bounds(), &rep);
            let png = unsafe {
                rep.representationUsingType_properties(objc2_app_kit::NSBitmapImageFileType::PNG, &objc2_foundation::NSDictionary::new())
            };
            if let Some(png) = png {
                // As imagens mostram o histórico e os títulos de janela de verdade: só o dono lê.
                use std::{io::Write, os::unix::fs::OpenOptionsExt};
                // create_new (O_EXCL) nunca escreve em arquivo que já existe nem segue link
                // simbólico: apaga o nome antigo e cria do zero; se algo falhar, não grava.
                let path = format!("{dir}/vupt-{name}.png");
                let _ = std::fs::remove_file(&path);
                match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path) {
                    Ok(mut file) => {
                        if file.write_all(&png.to_vec()).is_err() {
                            let _ = std::fs::remove_file(&path);
                        }
                    }
                    Err(e) => eprintln!("vupt: não gravei {path}: {e}"),
                }
            }
        };
        let save = |name: &str| save_view(&view, name);
        if let Some(grid) = switcher::snapshot_view(c.mtm()) {
            save_view(&grid, "alternador");
        }
        if let Some(view) = clipboard::snapshot_view() {
            save_view(&view, "historico");
        }
        for (name, query) in [("paleta", ""), ("paleta-busca", "ca")] {
            if let Some(view) = palette::snapshot_view(query) {
                save_view(&view, name);
            }
        }
        // Caches e apps de verdade; sem varrer Documentos etc.
        let home = home();
        // Pastas de projeto: só as da pasta de onde a conferência roda (o `target` deste repo).
        let here = std::env::current_dir().unwrap_or_default();
        ivars.scan.replace([
            sys::caches(&home, MIN_CACHE, LIST_MAX),
            Vec::new(),
            sys::project_dirs(&here, MIN_CACHE, LIST_MAX),
            sys::apps(&sys::app_dirs(&home), LIST_MAX),
            Vec::new(),
        ]);
        ivars.scanned.set(true);
        c.render_storage(None);
        c.toggle_row(0);
        for index in 0..SECTIONS.len() {
            c.select(index);
            save(&index.to_string());
        }
        c.select(STORAGE);
        ivars.mode.set(PROJECTS);
        c.render_storage(None);
        save("projetos");
        ivars.mode.set(APPS);
        c.render_storage(None);
        save("apps");
        // ponytail: detalhe só do primeiro app; procurar o que mais deixou restos mede
        // pastas enormes e leva minutos.
        if !ivars.scan.borrow()[APPS].is_empty() {
            c.open_app(0);
            // Aqui pode esperar: não há ninguém usando o painel.
            let pending = ivars.detail_rx.take();
            if let Some(detail) = pending.and_then(|rx| rx.recv().ok()) {
                c.show_detail(detail);
            }
            save("detalhe");
        }
    }
}
