//! Janela principal: barra lateral e seções (mockup da pág. 6 do manual da marca).
//! Só consome enquanto está aberta: o temporizador nasce ao abrir e morre ao fechar.

use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication, NSApplicationActivationPolicy,
    NSApplicationDelegate, NSBackingStoreType, NSBox, NSBoxType, NSButton, NSColor, NSFont,
    NSImage, NSImageView, NSLineBreakMode, NSMenu, NSMenuItem, NSTextAlignment, NSTextField,
    NSTitlePosition, NSView, NSWindow, NSWindowDelegate, NSWindowStyleMask,
    NSWindowTitleVisibility, NSWorkspace,
};
use objc2_foundation::{
    ns_string, NSBundle, NSData, NSFileManager, NSFileSystemFreeSize, NSFileSystemSize, NSHomeDirectory,
    NSNotification, NSNumber, NSPoint, NSProcessInfo, NSRect, NSSize, NSString, NSTimer, NSURL,
};

use crate::sys;

const W: f64 = 880.0;
const H: f64 = 560.0;
const SIDE: f64 = 200.0;
const PAGE_W: f64 = W - SIDE;
const PAD: f64 = 32.0;
const BAR_W: f64 = PAGE_W - 2.0 * PAD;
const ROWS: usize = 12;
const MEMORY: usize = 4;
const STORAGE: usize = 3;
const ST_ROWS: usize = 10;
/// Abaixo disto não vale a linha na lista.
const MIN_CACHE: u64 = 10 << 20;
const MIN_BIG: u64 = 100 << 20;
/// Quantos itens cada lista guarda; a tela mostra `ST_ROWS` por página.
const LIST_MAX: usize = 60;
/// Abas: nome, x e largura.
const ST_MODES: [(&str, f64, f64); 3] = [("Caches", 0.0, 60.0), ("Maiores arquivos", 76.0, 130.0), ("Apps", 222.0, 50.0)];
const APPS: usize = 2;
/// Lista do app escolhido na aba Apps: o app e o que ele deixou em ~/Library.
const DETAIL: usize = 3;

// Cores do kit (brand/tokens).
const CARBON: u32 = 0x111113;
const GRAPHITE: u32 = 0x242428;
const VOLT: u32 = 0xC8FA75;
const CLOUD: u32 = 0xF5F5F3;
const MUTED: u32 = 0xA1A1AA;

const SECTIONS: [(&str, &[u8]); 6] = [
    ("Visão geral", include_bytes!("../brand/icons/ui/overview.svg")),
    ("Janelas", include_bytes!("../brand/icons/ui/windows.svg")),
    ("Clipboard", include_bytes!("../brand/icons/ui/clipboard.svg")),
    ("Armazenamento", include_bytes!("../brand/icons/ui/storage.svg")),
    ("Memória", include_bytes!("../brand/icons/ui/memory.svg")),
    ("Ajustes", include_bytes!("../brand/icons/ui/settings.svg")),
];

/// Texto das seções que ainda não têm tela própria.
const NOTES: [&str; 6] = [
    "",
    "⌥Tab alterna entre as janelas abertas.\n←/→ navega · M minimiza · W fecha a janela · Q encerra o app.\n\nEm construção: lista de janelas e ajustes do alternador.",
    "⌘⇧V abre o histórico com busca.\n\nEm construção: histórico nesta janela, fixar e apagar itens.",
    "",
    "",
    "Os ajustes ficam em ~/.config/vupt/config.toml.\n\nEm construção: editar atalhos, abrir no login e apps ignorados por aqui.",
];

thread_local! {
    static CONTROLLER: OnceCell<Retained<Controller>> = const { OnceCell::new() };
}

struct NavItem {
    cell: Retained<NSBox>,
    label: Retained<NSTextField>,
    icon: Retained<NSImageView>,
}

struct Ivars {
    window: Retained<NSWindow>,
    pages: Vec<Retained<NSView>>,
    nav: Vec<NavItem>,
    /// Resumo de cada cartão da visão geral, na ordem das seções 1 a 4.
    cards: Vec<Retained<NSTextField>>,
    mem_head: Retained<NSTextField>,
    mem_stats: Retained<NSTextField>,
    bar: Retained<NSBox>,
    rows: Vec<[Retained<NSTextField>; 3]>,
    timer: RefCell<Option<Retained<NSTimer>>>,
    current: Cell<usize>,
    total_mem: u64,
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
    st_foot: Retained<NSTextField>,
    /// Botão "Mover para a Lixeira": fundo e texto, que mudam quando há algo marcado.
    st_trash: (Retained<NSBox>, Retained<NSTextField>),
    /// Caches, maiores arquivos, apps e o detalhe do app escolhido.
    scan: RefCell<[Vec<sys::Item>; 4]>,
    scanned: Cell<bool>,
    mode: Cell<usize>,
    /// Existe enquanto a análise roda em outra thread.
    rx: RefCell<Option<Receiver<[Vec<sys::Item>; 3]>>>,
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
        #[unsafe(method(windowWillClose:))]
        fn will_close(&self, _notification: &NSNotification) {
            if let Some(timer) = self.ivars().timer.take() {
                timer.invalidate();
            }
        }
    }

    unsafe impl NSApplicationDelegate for Controller {
        /// Abrir o app pelo Finder ou por Apps com ele já rodando mostra a janela.
        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn reopen(&self, _app: &NSApplication, _visible: bool) -> bool {
            self.show();
            true
        }
    }

    impl Controller {
        #[unsafe(method(navigate:))]
        fn navigate(&self, sender: &NSButton) {
            self.select(sender.tag() as usize);
        }

        #[unsafe(method(tick:))]
        fn tick(&self, _timer: Option<&AnyObject>) {
            self.refresh();
            self.poll_scan();
        }

        #[unsafe(method(storageMode:))]
        fn storage_mode(&self, sender: &NSButton) {
            self.ivars().mode.set(sender.tag() as usize);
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
            let mut message = format!("Movido para a Lixeira: {moved} ({}).", sys::human(bytes));
            if failed > 0 {
                message += &format!(" {failed} não puderam ser movidos.");
            }
            self.render_storage(Some(&message));
            self.refresh();
        }

        #[unsafe(method(showWindow:))]
        fn show_window(&self, _sender: Option<&AnyObject>) {
            self.show();
        }
    }
);

impl Controller {
    fn show(&self) {
        let ivars = self.ivars();
        self.refresh();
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
        // O app é só um ícone na barra; sem ativar, a janela abriria atrás das outras.
        #[allow(deprecated)]
        NSApplication::sharedApplication(self.mtm()).activateIgnoringOtherApps(true);
        ivars.window.makeKeyAndOrderFront(None);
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
    /// ponytail: mede os restos na thread principal; passar para a thread da análise se travar.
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
        // Vêm marcados o app e os restos achados pelo identificador; os achados só pelo nome
        // (que pode coincidir com o de outro app) ficam para a pessoa marcar.
        let home = home();
        let mut items = sys::leftovers(&home, &id, "");
        let by_id = items.len();
        for item in sys::leftovers(&home, "", &name) {
            if !items.iter().any(|known| known.path == item.path) {
                items.push(item);
            }
        }
        items.insert(0, sys::Item { path, size });
        ivars.scan.borrow_mut()[DETAIL] = items;
        ivars.mode.set(DETAIL);
        self.render_storage(None);
        let marks = (0..ivars.scan.borrow()[DETAIL].len()).map(|i| i <= by_id).collect();
        ivars.checked.replace(marks);
        self.draw_rows();
        self.update_foot(None);
    }

    /// O temporizador de 2 s da janela busca o resultado da análise.
    fn poll_scan(&self) {
        let ivars = self.ivars();
        let result = match ivars.rx.borrow().as_ref() {
            Some(rx) => rx.try_recv(),
            None => return,
        };
        match result {
            Ok([caches, big, apps]) => {
                ivars.scan.replace([caches, big, apps, Vec::new()]);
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
                        Some(folder) if mode == 1 || mode == DETAIL => match folder.strip_prefix(&home) {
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
            "Clique em Analisar. Nada é apagado: você marca e o Vupt manda para a Lixeira.".to_string()
        } else if items.is_empty() {
            "Nada grande o bastante por aqui.".to_string()
        } else if mode == APPS {
            "Clique num app para ver o que sai junto com ele.".to_string()
        } else {
            "Marque o que quer mover para a Lixeira.".to_string()
        };
        ivars.st_foot.setStringValue(&NSString::from_str(&text));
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
        for (i, item) in ivars.nav.iter().enumerate() {
            let on = i == index;
            let tint = color(if on { VOLT } else { MUTED }, 1.0);
            let fill = if on { color(VOLT, 0.12) } else { NSColor::clearColor() };
            let text = color(if on { VOLT } else { CLOUD }, 1.0);
            item.cell.setFillColor(&fill);
            item.label.setTextColor(Some(&text));
            item.icon.setContentTintColor(Some(&tint));
        }
        self.refresh();
    }

    /// ponytail: roda `vm_stat` e `ps` na thread principal a cada 2 s com a janela aberta;
    /// passar para uma thread se a janela engasgar.
    fn refresh(&self) {
        let ivars = self.ivars();
        let current = ivars.current.get();
        let mem = sys::memory();
        let total = ivars.total_mem;
        let head = match &mem {
            Some(mem) => format!("{} de {} em uso", sys::human(mem.used()), sys::human(total)),
            None => "Não foi possível ler a memória".to_string(),
        };
        if current == 0 {
            let apps = NSWorkspace::sharedWorkspace()
                .runningApplications()
                .iter()
                .filter(|app| app.activationPolicy() == NSApplicationActivationPolicy::Regular)
                .count();
            let texts = [
                format!("{apps} apps abertos"),
                format!("{} itens no histórico", crate::clipboard::count()),
                disk().map_or("—".to_string(), |(free, _)| format!("{} livres", sys::human(free))),
                head.clone(),
            ];
            for (label, text) in ivars.cards.iter().zip(texts) {
                label.setStringValue(&NSString::from_str(&text));
            }
        }
        if current == STORAGE {
            if let Some((free, total)) = disk() {
                let frac = (1.0 - free as f64 / total.max(1) as f64).clamp(0.0, 1.0);
                ivars.st_bar.setFrameSize(NSSize::new(BAR_W * frac, 10.0));
                ivars.st_head.setStringValue(&NSString::from_str(&format!(
                    "{} livres de {}",
                    sys::human(free),
                    sys::human(total)
                )));
            }
        }
        if current == MEMORY {
            ivars.mem_head.setStringValue(&NSString::from_str(&head));
            if let Some(mem) = &mem {
                let frac = (mem.used() as f64 / total.max(1) as f64).min(1.0);
                ivars.bar.setFrameSize(NSSize::new(BAR_W * frac, 10.0));
                ivars.mem_stats.setStringValue(&NSString::from_str(&format!(
                    "Apps {}  ·  Residente {}  ·  Comprimida {}  ·  Disponível {}",
                    sys::human(mem.app),
                    sys::human(mem.wired),
                    sys::human(mem.compressed),
                    sys::human(total.saturating_sub(mem.used())),
                )));
            }
            let procs = sys::top_processes(ROWS);
            for (i, row) in ivars.rows.iter().enumerate() {
                let texts = match procs.get(i) {
                    Some(p) => [p.name.clone(), sys::human(p.rss), format!("{} %", p.cpu.replace('.', ","))],
                    None => Default::default(),
                };
                for (label, text) in row.iter().zip(texts) {
                    label.setStringValue(&NSString::from_str(&text));
                }
            }
        }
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

fn color(hex: u32, alpha: f64) -> Retained<NSColor> {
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

pub fn init(mtm: MainThreadMarker, menu: &NSMenu, app: &NSApplication) {
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::Miniaturizable
        | NSWindowStyleMask::FullSizeContentView;
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(W, H)),
            style,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(ns_string!("Vupt"));
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setTitlebarAppearsTransparent(true);
    window.setBackgroundColor(Some(&color(CARBON, 1.0)));
    window.setAppearance(NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }).as_deref());
    window.center();
    let content = window.contentView().expect("janela sem contentView");
    let mut actions = Vec::new();

    // Barra lateral.
    content.addSubview(&icon(
        mtm,
        include_bytes!("../brand/logos/wordmark-dark.svg"),
        CLOUD,
        rect(H, 20.0, 40.0, 88.0, 42.0),
    ));
    let mut nav = Vec::new();
    for (i, (name, svg)) in SECTIONS.iter().enumerate() {
        let frame = rect(H, 12.0, 104.0 + i as f64 * 40.0, SIDE - 24.0, 34.0);
        let cell = boxed(mtm, frame, &NSColor::clearColor(), 8.0);
        let image = icon(mtm, svg, MUTED, rect(34.0, 10.0, 8.0, 18.0, 18.0));
        let text = label(mtm, name, 13.0, false, CLOUD, rect(34.0, 38.0, 8.0, SIDE - 70.0, 18.0));
        cell.addSubview(&image);
        cell.addSubview(&text);
        content.addSubview(&cell);
        let button = click(mtm, frame, name, i);
        content.addSubview(&button);
        actions.push((button, sel!(navigate:)));
        nav.push(NavItem { cell, label: text, icon: image });
    }

    // Páginas.
    let mut pages = Vec::new();
    let mut cards = Vec::new();
    let mut rows = Vec::new();
    let mem_head = label(mtm, "", 15.0, false, CLOUD, rect(H, PAD, 96.0, BAR_W, 20.0));
    let mem_stats = label(mtm, "", 12.0, false, MUTED, rect(H, PAD, 146.0, BAR_W, 16.0));
    let bar = boxed(mtm, rect(H, PAD, 126.0, 0.0, 10.0), &color(VOLT, 1.0), 5.0);
    let st_head = label(mtm, "", 15.0, false, CLOUD, rect(H, PAD, 96.0, BAR_W, 20.0));
    let st_bar = boxed(mtm, rect(H, PAD, 126.0, 0.0, 10.0), &color(VOLT, 1.0), 5.0);
    let st_foot = label(mtm, "", 12.0, false, MUTED, rect(H, PAD, 506.0, BAR_W - 200.0, 16.0));
    let trash_frame = rect(H, PAD + BAR_W - 180.0, 498.0, 180.0, 30.0);
    let st_trash = pill(mtm, trash_frame, "Mover para a Lixeira", GRAPHITE, MUTED);
    let st_pager = label(mtm, "", 12.0, false, MUTED, rect(H, PAD + BAR_W - 290.0, 163.0, 110.0, 16.0));
    st_pager.setAlignment(NSTextAlignment::Right);
    let mut st_tabs = Vec::new();
    let mut st_rows = Vec::new();
    for (i, (name, _)) in SECTIONS.iter().enumerate() {
        let page = NSView::initWithFrame(mtm.alloc(), NSRect::new(NSPoint::new(SIDE, 0.0), NSSize::new(PAGE_W, H)));
        if i == 0 {
            page.addSubview(&label(mtm, "Seu Mac, em fluxo.", 28.0, true, CLOUD, rect(H, PAD, 52.0, BAR_W, 36.0)));
            page.addSubview(&label(
                mtm,
                "Tudo o que você precisa, em um só lugar.",
                14.0,
                false,
                MUTED,
                rect(H, PAD, 92.0, BAR_W, 20.0),
            ));
            let (card_w, card_h) = ((BAR_W - 16.0) / 2.0, 140.0);
            for n in 0..4 {
                let section = n + 1;
                let frame = rect(
                    H,
                    PAD + (n % 2) as f64 * (card_w + 16.0),
                    150.0 + (n / 2) as f64 * (card_h + 16.0),
                    card_w,
                    card_h,
                );
                let card = boxed(mtm, frame, &color(GRAPHITE, 1.0), 12.0);
                card.addSubview(&icon(mtm, SECTIONS[section].1, VOLT, rect(card_h, 20.0, 20.0, 24.0, 24.0)));
                card.addSubview(&label(mtm, SECTIONS[section].0, 16.0, true, CLOUD, rect(card_h, 20.0, 62.0, card_w - 40.0, 22.0)));
                let value = label(mtm, "", 13.0, false, MUTED, rect(card_h, 20.0, 90.0, card_w - 40.0, 18.0));
                card.addSubview(&value);
                cards.push(value);
                page.addSubview(&card);
                let button = click(mtm, frame, SECTIONS[section].0, section);
                page.addSubview(&button);
                actions.push((button, sel!(navigate:)));
            }
        } else {
            page.addSubview(&label(mtm, name, 24.0, true, CLOUD, rect(H, PAD, 52.0, BAR_W, 32.0)));
        }
        if i == STORAGE {
            page.addSubview(&st_head);
            page.addSubview(&boxed(mtm, rect(H, PAD, 126.0, BAR_W, 10.0), &color(GRAPHITE, 1.0), 5.0));
            page.addSubview(&st_bar);
            page.addSubview(&st_pager);
            for (n, text) in ["‹", "›"].iter().enumerate() {
                let frame = rect(H, PAD + BAR_W - 172.0 + n as f64 * 32.0, 159.0, 24.0, 24.0);
                page.addSubview(&pill(mtm, frame, text, GRAPHITE, CLOUD).0);
                let button = click(mtm, frame, if n == 0 { "Página anterior" } else { "Próxima página" }, n);
                page.addSubview(&button);
                actions.push((button, sel!(page:)));
            }
            for (m, (text, x, w)) in ST_MODES.iter().enumerate() {
                let frame = rect(H, PAD + x, 162.0, *w, 18.0);
                let tab = label(mtm, text, 13.0, true, MUTED, frame);
                page.addSubview(&tab);
                st_tabs.push(tab);
                let button = click(mtm, frame, text, m);
                page.addSubview(&button);
                actions.push((button, sel!(storageMode:)));
            }
            let scan_frame = rect(H, PAD + BAR_W - 100.0, 156.0, 100.0, 30.0);
            page.addSubview(&pill(mtm, scan_frame, "Analisar", VOLT, CARBON).0);
            let button = click(mtm, scan_frame, "Analisar", 0);
            page.addSubview(&button);
            actions.push((button, sel!(scan:)));
            for r in 0..ST_ROWS {
                let y = 204.0 + r as f64 * 28.0;
                let mark = boxed(mtm, rect(H, PAD, y + 2.0, 16.0, 16.0), &color(GRAPHITE, 1.0), 4.0);
                let name = label(mtm, "", 13.0, false, CLOUD, rect(H, PAD + 28.0, y + 1.0, BAR_W - 140.0, 18.0));
                name.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
                let size = label(mtm, "", 13.0, false, MUTED, rect(H, PAD + BAR_W - 100.0, y + 1.0, 100.0, 18.0));
                size.setAlignment(NSTextAlignment::Right);
                for view in [&*mark as &NSView, &name, &size] {
                    page.addSubview(view);
                }
                let button = click(mtm, rect(H, PAD, y, BAR_W, 22.0), "Marcar linha", r);
                page.addSubview(&button);
                actions.push((button, sel!(toggle:)));
                st_rows.push((mark, name, size));
            }
            page.addSubview(&st_foot);
            page.addSubview(&st_trash.0);
            let button = click(mtm, trash_frame, "Mover para a Lixeira", 0);
            page.addSubview(&button);
            actions.push((button, sel!(trash:)));
        }
        if i == MEMORY {
            page.addSubview(&mem_head);
            page.addSubview(&boxed(mtm, rect(H, PAD, 126.0, BAR_W, 10.0), &color(GRAPHITE, 1.0), 5.0));
            page.addSubview(&bar);
            page.addSubview(&mem_stats);
            page.addSubview(&label(mtm, "Processos que mais usam memória", 13.0, true, CLOUD, rect(H, PAD, 192.0, 300.0, 18.0)));
            for (text, x) in [("Memória", BAR_W - 170.0), ("CPU", BAR_W - 70.0)] {
                let head = label(mtm, text, 12.0, false, MUTED, rect(H, PAD + x, 193.0, 70.0, 16.0));
                head.setAlignment(NSTextAlignment::Right);
                page.addSubview(&head);
            }
            for r in 0..ROWS {
                let y = 222.0 + r as f64 * 26.0;
                let name = label(mtm, "", 13.0, false, CLOUD, rect(H, PAD, y, BAR_W - 190.0, 18.0));
                let mem = label(mtm, "", 13.0, false, CLOUD, rect(H, PAD + BAR_W - 170.0, y, 70.0, 18.0));
                let cpu = label(mtm, "", 13.0, false, MUTED, rect(H, PAD + BAR_W - 70.0, y, 70.0, 18.0));
                mem.setAlignment(NSTextAlignment::Right);
                cpu.setAlignment(NSTextAlignment::Right);
                for view in [&name, &mem, &cpu] {
                    page.addSubview(view);
                }
                rows.push([name, mem, cpu]);
            }
        } else if !NOTES[i].is_empty() {
            let note = label(mtm, NOTES[i], 14.0, false, MUTED, rect(H, PAD, 100.0, BAR_W, 120.0));
            note.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
            page.addSubview(&note);
        }
        content.addSubview(&page);
        pages.push(page);
    }

    let this = mtm.alloc::<Controller>().set_ivars(Ivars {
        window,
        pages,
        nav,
        cards,
        mem_head,
        mem_stats,
        bar,
        rows,
        timer: RefCell::new(None),
        current: Cell::new(0),
        total_mem: NSProcessInfo::processInfo().physicalMemory(),
        st_head,
        st_bar,
        st_tabs,
        st_rows,
        checked: RefCell::new(Vec::new()),
        offset: Cell::new(0),
        st_pager,
        st_foot,
        st_trash,
        scan: RefCell::new(Default::default()),
        scanned: Cell::new(false),
        mode: Cell::new(0),
        rx: RefCell::new(None),
    });
    let controller: Retained<Controller> = unsafe { msg_send![super(this), init] };
    for (button, action) in &actions {
        unsafe {
            button.setTarget(Some(&controller));
            button.setAction(Some(*action));
        }
    }
    controller.ivars().window.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    app.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    controller.render_storage(None);
    controller.select(0);

    let open = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            ns_string!("Abrir o Vupt"),
            Some(sel!(showWindow:)),
            ns_string!(""),
        )
    };
    unsafe { open.setTarget(Some(&controller)) };
    menu.addItem(&open);
    menu.addItem(&NSMenuItem::separatorItem(mtm));

    CONTROLLER.with(|c| c.set(controller).ok());
}

pub fn show() {
    CONTROLLER.with(|c| c.get().map(|c| c.show()));
}

/// Só para conferir o layout sem permissão de gravação de tela:
/// `VUPT_SNAPSHOT=<pasta> vupt` grava um PNG por seção (e os modos do Armazenamento) e sai.
pub fn snapshot(dir: &str) {
    CONTROLLER.with(|c| {
        let Some(c) = c.get() else { return };
        let ivars = c.ivars();
        let Some(view) = ivars.window.contentView() else { return };
        let save = |name: &str| {
            let Some(rep) = view.bitmapImageRepForCachingDisplayInRect(view.bounds()) else { return };
            view.cacheDisplayInRect_toBitmapImageRep(view.bounds(), &rep);
            let png = unsafe {
                rep.representationUsingType_properties(objc2_app_kit::NSBitmapImageFileType::PNG, &objc2_foundation::NSDictionary::new())
            };
            if let Some(png) = png {
                png.writeToFile_atomically(&NSString::from_str(&format!("{dir}/vupt-{name}.png")), true);
            }
        };
        // Caches e apps de verdade; sem varrer Documentos etc.
        let home = home();
        ivars.scan.replace([
            sys::caches(&home, MIN_CACHE, LIST_MAX),
            Vec::new(),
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
        ivars.mode.set(APPS);
        c.render_storage(None);
        save("apps");
        // O detalhe do app que mais deixou restos, para ver a lista cheia.
        let count = ivars.scan.borrow()[APPS].len();
        let best = (0..count).max_by_key(|i| {
            c.open_app(*i);
            ivars.scan.borrow()[DETAIL].len()
        });
        if let Some(best) = best {
            c.open_app(best);
            save("detalhe");
        }
    });
}
