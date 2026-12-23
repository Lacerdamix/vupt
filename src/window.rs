//! Janela principal: barra lateral e seções (mockup da pág. 6 do manual da marca).
//! Só consome enquanto está aberta: o temporizador nasce ao abrir e morre ao fechar.

use std::cell::{Cell, OnceCell, RefCell};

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
    ns_string, NSData, NSFileManager, NSFileSystemFreeSize, NSNotification, NSNumber, NSPoint,
    NSProcessInfo, NSRect, NSSize, NSString, NSTimer,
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
    "Em construção: caches, maiores arquivos e desinstalador.\nNada será apagado sem você ver a lista antes; tudo vai para a Lixeira.",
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
                free_disk().map_or("—".to_string(), |b| format!("{} livres", sys::human(b))),
                head.clone(),
            ];
            for (label, text) in ivars.cards.iter().zip(texts) {
                label.setStringValue(&NSString::from_str(&text));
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

fn free_disk() -> Option<u64> {
    let attrs = NSFileManager::defaultManager().attributesOfFileSystemForPath_error(ns_string!("/")).ok()?;
    let free = attrs.objectForKey(unsafe { NSFileSystemFreeSize })?;
    Some(free.downcast::<NSNumber>().ok()?.unsignedLongLongValue())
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
    let mut buttons = Vec::new();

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
        buttons.push(button);
        nav.push(NavItem { cell, label: text, icon: image });
    }

    // Páginas.
    let mut pages = Vec::new();
    let mut cards = Vec::new();
    let mut rows = Vec::new();
    let mem_head = label(mtm, "", 15.0, false, CLOUD, rect(H, PAD, 96.0, BAR_W, 20.0));
    let mem_stats = label(mtm, "", 12.0, false, MUTED, rect(H, PAD, 146.0, BAR_W, 16.0));
    let bar = boxed(mtm, rect(H, PAD, 126.0, 0.0, 10.0), &color(VOLT, 1.0), 5.0);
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
                buttons.push(button);
            }
        } else {
            page.addSubview(&label(mtm, name, 24.0, true, CLOUD, rect(H, PAD, 52.0, BAR_W, 32.0)));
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
    });
    let controller: Retained<Controller> = unsafe { msg_send![super(this), init] };
    for button in &buttons {
        unsafe {
            button.setTarget(Some(&controller));
            button.setAction(Some(sel!(navigate:)));
        }
    }
    controller.ivars().window.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    app.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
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
/// `VUPT_SNAPSHOT=<pasta> vupt` grava um PNG por seção e sai.
pub fn snapshot(dir: &str) {
    CONTROLLER.with(|c| {
        let Some(c) = c.get() else { return };
        let Some(view) = c.ivars().window.contentView() else { return };
        for index in 0..SECTIONS.len() {
            c.select(index);
            let Some(rep) = view.bitmapImageRepForCachingDisplayInRect(view.bounds()) else { continue };
            view.cacheDisplayInRect_toBitmapImageRep(view.bounds(), &rep);
            let png = unsafe {
                rep.representationUsingType_properties(objc2_app_kit::NSBitmapImageFileType::PNG, &objc2_foundation::NSDictionary::new())
            };
            if let Some(png) = png {
                png.writeToFile_atomically(&NSString::from_str(&format!("{dir}/vupt-{index}.png")), true);
            }
        }
    });
}
