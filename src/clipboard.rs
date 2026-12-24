//! Clipboard: vigia o pasteboard, guarda o histórico e mostra o painel de busca (⌘⇧V).

use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::c_void;
use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication, NSBackingStoreType, NSButton,
    NSColor, NSControl, NSControlStateValueOff, NSControlStateValueOn, NSControlTextEditingDelegate, NSEvent,
    NSEventModifierFlags, NSFont, NSLineBreakMode, NSMenu, NSMenuItem, NSPanel, NSPasteboard, NSPasteboardTypeString,
    NSScreen, NSScrollView, NSSearchField, NSSearchFieldDelegate, NSTableColumn, NSTableView, NSTableViewDataSource,
    NSTextAlignment, NSTextField, NSTextFieldCell, NSTextFieldDelegate, NSTextView, NSWindowCollectionBehavior,
    NSWindowDelegate, NSWindowStyleMask, NSWindowTitleVisibility, NSWorkspace,
};
use objc2_core_foundation::{
    kCFRunLoopCommonModes, CFAbsoluteTimeGetCurrent, CFRunLoop, CFRunLoopTimer,
};
use objc2_core_graphics::{CGEvent, CGEventFlags, CGEventTapLocation};
use objc2_foundation::{
    ns_string, NSIndexSet, NSInteger, NSNotification, NSPoint, NSRect, NSSize, NSString,
};

use crate::config;
use crate::store::Store;

/// Marcas que gerenciadores de senha põem no que não deve ser guardado (nspasteboard.org).
const SECRET_TYPES: &[&str] = &["org.nspasteboard.ConcealedType", "org.nspasteboard.TransientType"];

const WIDTH: f64 = 640.0;
const HEIGHT: f64 = 460.0;
const SEARCH_AREA: f64 = 56.0;
const FOOT_AREA: f64 = 34.0;
/// Cabem duas linhas do texto copiado.
const ROW_H: f64 = 42.0;
pub const KEY_V: i64 = 9;

thread_local! {
    static CONTROLLER: OnceCell<Retained<Controller>> = const { OnceCell::new() };
}

struct Ivars {
    panel: Retained<NSPanel>,
    search: Retained<NSSearchField>,
    table: Retained<NSTableView>,
    store: RefCell<Store>,
    /// Índices do store que passam na busca, na ordem mostrada.
    shown: RefCell<Vec<usize>>,
    change_count: Cell<NSInteger>,
    paused: Cell<bool>,
    /// "Pausar clipboard" do menu, para a marca acompanhar o painel.
    pause_item: Retained<NSMenuItem>,
    /// Havia um app ignorado em foco no tick anterior.
    ignored_front: Cell<bool>,
}

define_class!(
    // SAFETY: NSObject não tem exigências de subclasse e Controller não implementa Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "VuptClipboardController"]
    #[ivars = Ivars]
    struct Controller;

    unsafe impl NSObjectProtocol for Controller {}

    unsafe impl NSTableViewDataSource for Controller {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn number_of_rows(&self, _table: &NSTableView) -> NSInteger {
            self.ivars().shown.borrow().len() as NSInteger
        }

        #[unsafe(method_id(tableView:objectValueForTableColumn:row:))]
        fn object_value(
            &self,
            _table: &NSTableView,
            column: Option<&NSTableColumn>,
            row: NSInteger,
        ) -> Option<Retained<AnyObject>> {
            let number = column.is_some_and(|c| &*c.identifier() == ns_string!("atalho"));
            self.preview_at(row, number)
        }
    }

    unsafe impl NSControlTextEditingDelegate for Controller {
        #[unsafe(method(controlTextDidChange:))]
        fn text_changed(&self, _notification: &NSNotification) {
            self.refilter();
        }

        /// O foco fica sempre na busca; setas, Enter e Esc agem sobre a lista.
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn do_command(&self, _control: &NSControl, _text: &NSTextView, command: Sel) -> bool {
            self.handle_command(command)
        }
    }

    unsafe impl NSTextFieldDelegate for Controller {}
    unsafe impl NSSearchFieldDelegate for Controller {}

    unsafe impl NSWindowDelegate for Controller {
        /// Clicou fora: fecha.
        #[unsafe(method(windowDidResignKey:))]
        fn resigned_key(&self, _notification: &NSNotification) {
            self.ivars().panel.orderOut(None);
        }
    }

    impl Controller {
        /// Um clique na linha já cola.
        #[unsafe(method(rowClicked:))]
        fn row_clicked(&self, _sender: Option<&AnyObject>) {
            if self.ivars().table.clickedRow() >= 0 {
                self.paste_selected();
            }
        }

        /// ⌘1 a ⌘9: cola direto a linha daquele número.
        #[unsafe(method(quickPaste:))]
        fn quick_paste(&self, sender: &NSButton) {
            self.select(sender.tag() - 1);
            if self.ivars().table.selectedRow() == sender.tag() - 1 {
                self.paste_selected();
            }
        }

        /// Chamado um instante depois de fechar o painel, já com o foco de volta no app.
        #[unsafe(method(sendPaste))]
        fn send_paste(&self) {
            for down in [true, false] {
                let event = CGEvent::new_keyboard_event(None, KEY_V as u16, down);
                CGEvent::set_flags(event.as_deref(), CGEventFlags::MaskCommand);
                CGEvent::post(CGEventTapLocation::HIDEventTap, event.as_deref());
            }
        }

        #[unsafe(method(togglePause:))]
        fn toggle_pause(&self, _sender: Option<&AnyObject>) {
            self.flip_pause();
        }

        #[unsafe(method(clearHistory:))]
        fn clear_history(&self, _sender: Option<&AnyObject>) {
            self.clear();
        }
    }
);

impl Controller {
    fn flip_pause(&self) {
        let ivars = self.ivars();
        let paused = !ivars.paused.get();
        ivars.paused.set(paused);
        ivars.pause_item.setState(if paused { NSControlStateValueOn } else { NSControlStateValueOff });
    }

    fn clear(&self) {
        self.ivars().store.borrow_mut().clear();
        self.refilter();
    }

    fn preview_at(&self, row: NSInteger, number: bool) -> Option<Retained<AnyObject>> {
        let text = match number {
            true if row < 9 => format!("⌘{}", row + 1),
            true => String::new(),
            false => preview(&self.text_at(row)?),
        };
        let text = NSString::from_str(&text);
        Some(Retained::into_super(Retained::into_super(text)))
    }

    fn handle_command(&self, command: Sel) -> bool {
        if command == sel!(moveDown:) {
            self.move_selection(1);
        } else if command == sel!(moveUp:) {
            self.move_selection(-1);
        } else if command == sel!(insertNewline:) {
            self.paste_selected();
        } else if command == sel!(deleteToBeginningOfLine:) {
            // ⌘⌫ apaga o item selecionado do histórico.
            let row = self.ivars().table.selectedRow();
            let index = usize::try_from(row).ok().and_then(|row| self.ivars().shown.borrow().get(row).copied());
            if let Some(index) = index {
                self.ivars().store.borrow_mut().remove(index);
                self.refilter();
                self.select(row.min(self.ivars().shown.borrow().len() as NSInteger - 1));
            }
        } else if command == sel!(cancelOperation:) {
            self.ivars().panel.orderOut(None);
        } else {
            return false;
        }
        true
    }

    fn text_at(&self, row: NSInteger) -> Option<String> {
        let index = *self.ivars().shown.borrow().get(usize::try_from(row).ok()?)?;
        self.ivars().store.borrow().items.get(index).cloned()
    }

    /// Refaz a lista a partir do texto da busca e seleciona o primeiro.
    fn refilter(&self) {
        let ivars = self.ivars();
        let shown = ivars.store.borrow().search(&ivars.search.stringValue().to_string());
        *ivars.shown.borrow_mut() = shown; // o borrow termina antes de reloadData chamar de volta
        ivars.table.reloadData();
        self.select(0);
    }

    fn select(&self, row: NSInteger) {
        let table = &self.ivars().table;
        if row < 0 || row >= self.ivars().shown.borrow().len() as NSInteger {
            return;
        }
        table.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row as usize), false);
        table.scrollRowToVisible(row);
    }

    fn move_selection(&self, delta: NSInteger) {
        self.select(self.ivars().table.selectedRow() + delta);
    }

    fn toggle(&self) {
        let ivars = self.ivars();
        if ivars.panel.isVisible() {
            ivars.panel.orderOut(None);
            return;
        }
        ivars.search.setStringValue(ns_string!(""));
        self.refilter();
        // No meio da tela onde o mouse está, um pouco acima do centro.
        let mouse = NSEvent::mouseLocation();
        let mtm = self.mtm();
        let screen = NSScreen::screens(mtm)
            .iter()
            .find(|screen| {
                let f = screen.frame();
                mouse.x >= f.origin.x && mouse.x < f.origin.x + f.size.width && mouse.y >= f.origin.y && mouse.y < f.origin.y + f.size.height
            })
            .or_else(|| NSScreen::mainScreen(mtm));
        match screen {
            Some(screen) => {
                let f = screen.visibleFrame();
                ivars.panel.setFrameOrigin(NSPoint::new(
                    f.origin.x + (f.size.width - WIDTH) / 2.0,
                    f.origin.y + (f.size.height - HEIGHT) * 0.6,
                ));
            }
            None => ivars.panel.center(),
        }
        // Painel não ativável: recebe teclado sem tirar o app atual da frente.
        ivars.panel.makeKeyAndOrderFront(None);
        ivars.panel.makeFirstResponder(Some(&ivars.search));
    }

    /// Fecha o painel, põe o item no pasteboard e simula ⌘V no app em foco.
    fn paste_selected(&self) {
        let Some(text) = self.text_at(self.ivars().table.selectedRow()) else { return };
        self.ivars().panel.orderOut(None);
        write(&text);
        // Se o próprio Vupt está na frente (painel principal aberto), devolve o foco ao app
        // de antes; senão o ⌘V cairia no Vupt.
        let app = NSApplication::sharedApplication(self.mtm());
        let delay = if app.isActive() {
            app.hide(None);
            0.25f64
        } else {
            0.05f64
        };
        let _: () = unsafe {
            msg_send![self, performSelector: sel!(sendPaste), withObject: None::<&AnyObject>, afterDelay: delay]
        };
    }

    /// Roda a cada `poll_ms`. Só lê o conteúdo quando o contador muda.
    fn tick(&self) {
        let ivars = self.ivars();
        // Vale o app em foco agora ou no tick anterior: quem copia no gerenciador de senhas
        // e troca de app antes do próximo tick não pode escapar do filtro.
        let ignored_now = NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .and_then(|app| app.bundleIdentifier())
            .is_some_and(|id| is_ignored(&id.to_string()));
        let ignored_app = ivars.ignored_front.replace(ignored_now) || ignored_now;

        let pasteboard = NSPasteboard::generalPasteboard();
        let count = pasteboard.changeCount();
        if ivars.change_count.replace(count) == count || ivars.paused.get() || ignored_app {
            return;
        }
        // Lê o texto antes de checar as marcas: se o conteúdo mudar no meio, o contador
        // muda e descartamos, em vez de gravar um texto conferido contra as marcas de outro.
        let Some(text) = pasteboard.stringForType(unsafe { NSPasteboardTypeString }) else { return };
        let secret = config::get().ignore_concealed && pasteboard.types().is_none_or(|types| {
            types.iter().any(|t| SECRET_TYPES.contains(&t.to_string().as_str()))
        });
        let from_ignored = pasteboard
            .stringForType(ns_string!("org.nspasteboard.source"))
            .is_some_and(|id| is_ignored(&id.to_string()));
        if secret || from_ignored || pasteboard.changeCount() != count {
            return; // se mudou no meio, o próximo tick confere de novo
        }
        if ivars.store.borrow_mut().push(&text.to_string()) && ivars.panel.isVisible() {
            self.refilter();
        }
    }
}

/// Põe o texto no pasteboard. O watcher vê essa escrita e sobe o item para o topo do histórico.
fn write(text: &str) {
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    pasteboard.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString });
}

fn is_ignored(bundle_id: &str) -> bool {
    config::get().ignore_apps.iter().any(|app| app == bundle_id)
}

/// Uma linha para a lista: sem quebras e sem o texto inteiro.
fn preview(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(200) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line,
    }
}

fn history_path() -> PathBuf {
    let home = std::env::var_os("HOME").expect("HOME não definido");
    PathBuf::from(home).join("Library/Application Support/vupt/history")
}

fn menu_item(mtm: MainThreadMarker, title: &NSString, action: Sel, target: &Controller) -> Retained<NSMenuItem> {
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(mtm.alloc(), title, Some(action), ns_string!(""))
    };
    unsafe { item.setTarget(Some(target)) };
    item
}

/// Monta o painel uma vez (fica escondido), liga o watcher e põe os itens no menu.
pub fn init(mtm: MainThreadMarker, menu: &NSMenu) {
    let poll_secs = config::get().poll_secs;
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, HEIGHT));
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::NonactivatingPanel
        | NSWindowStyleMask::FullSizeContentView;
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        mtm.alloc(),
        frame,
        style,
        NSBackingStoreType::Buffered,
        true, // só cria a superfície de vídeo quando a janela aparece
    );
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setFloatingPanel(true);
    panel.setHidesOnDeactivate(false); // o app nunca fica ativo; sem isto o painel não aparece
    panel.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    panel.setTitlebarAppearsTransparent(true);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );

    panel.setAppearance(NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }).as_deref());
    panel.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(0.067, 0.067, 0.075, 1.0)));

    let search = NSSearchField::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(16.0, HEIGHT - 44.0), NSSize::new(WIDTH - 32.0, 30.0)),
    );
    search.setPlaceholderString(Some(ns_string!("Buscar no que você copiou")));
    search.setFont(Some(&NSFont::systemFontOfSize(15.0)));

    let list = NSRect::new(NSPoint::new(8.0, FOOT_AREA), NSSize::new(WIDTH - 16.0, HEIGHT - SEARCH_AREA - FOOT_AREA));
    let table = NSTableView::initWithFrame(mtm.alloc(), list);
    for (id, width) in [(ns_string!("texto"), WIDTH - 90.0), (ns_string!("atalho"), 40.0)] {
        let column = NSTableColumn::initWithIdentifier(mtm.alloc(), id);
        column.setWidth(width);
        column.setEditable(false);
        // SAFETY: a célula padrão de uma coluna de tabela é um NSTextFieldCell.
        let cell: Retained<NSTextFieldCell> = unsafe { Retained::cast_unchecked(column.dataCell()) };
        if width > 100.0 {
            // Até duas linhas do texto, com reticências no fim.
            cell.setWraps(true);
            cell.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
            cell.setTruncatesLastVisibleLine(true);
            cell.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        } else {
            cell.setAlignment(NSTextAlignment::Right);
            cell.setTextColor(Some(&NSColor::secondaryLabelColor()));
        }
        table.addTableColumn(&column);
    }
    table.setHeaderView(None);
    table.setRowHeight(ROW_H);
    table.setBackgroundColor(&NSColor::clearColor());

    let scroll = NSScrollView::initWithFrame(mtm.alloc(), list);
    scroll.setHasVerticalScroller(true);
    scroll.setDrawsBackground(false);
    scroll.setDocumentView(Some(&table));

    let foot = NSTextField::labelWithString(
        ns_string!("↩ ou clique cola   ·   ⌘1–9 cola direto   ·   ⌘⌫ apaga o item   ·   esc fecha"),
        mtm,
    );
    foot.setFont(Some(&NSFont::systemFontOfSize(11.0)));
    foot.setTextColor(Some(&NSColor::secondaryLabelColor()));
    foot.setAlignment(NSTextAlignment::Center);
    foot.setFrame(NSRect::new(NSPoint::new(16.0, 10.0), NSSize::new(WIDTH - 32.0, 14.0)));

    let content = panel.contentView().expect("painel sem contentView");
    content.addSubview(&search);
    content.addSubview(&scroll);
    content.addSubview(&foot);
    // Botões sem tamanho, só para dar ⌘1 a ⌘9 ao painel.
    let quick: Vec<Retained<NSButton>> = (1..=9)
        .map(|n| {
            let button = NSButton::initWithFrame(mtm.alloc(), NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)));
            button.setKeyEquivalent(&NSString::from_str(&n.to_string()));
            button.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
            button.setTag(n);
            content.addSubview(&button);
            button
        })
        .collect();
    let pause_item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(mtm.alloc(), ns_string!("Pausar clipboard"), Some(sel!(togglePause:)), ns_string!(""))
    };

    let this = mtm.alloc::<Controller>().set_ivars(Ivars {
        panel,
        search,
        table,
        store: RefCell::new(Store::load(history_path(), config::get().max_items)),
        shown: RefCell::new(Vec::new()),
        change_count: Cell::new(NSPasteboard::generalPasteboard().changeCount()),
        paused: Cell::new(false),
        pause_item,
        ignored_front: Cell::new(false),
    });
    let controller: Retained<Controller> = unsafe { msg_send![super(this), init] };

    let ivars = controller.ivars();
    unsafe {
        ivars.table.setDataSource(Some(ProtocolObject::from_ref(&*controller)));
        ivars.table.setTarget(Some(&controller));
        ivars.table.setAction(Some(sel!(rowClicked:)));
        ivars.pause_item.setTarget(Some(&controller));
        for button in &quick {
            button.setTarget(Some(&controller));
            button.setAction(Some(sel!(quickPaste:)));
        }
        ivars.search.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    }
    ivars.panel.setDelegate(Some(ProtocolObject::from_ref(&*controller)));

    menu.addItem(&ivars.pause_item);
    menu.addItem(&menu_item(mtm, ns_string!("Limpar histórico"), sel!(clearHistory:), &controller));
    menu.addItem(&NSMenuItem::separatorItem(mtm));

    let timer = unsafe {
        CFRunLoopTimer::new(
            None,
            CFAbsoluteTimeGetCurrent() + poll_secs,
            poll_secs,
            0,
            0,
            Some(poll),
            std::ptr::null_mut(),
        )
    }
    .expect("CFRunLoopTimerCreate");
    unsafe { timer.set_tolerance(poll_secs / 4.0) }; // deixa o sistema agrupar os despertares
    CFRunLoop::main()
        .expect("run loop principal")
        .add_timer(Some(&timer), unsafe { kCFRunLoopCommonModes });

    CONTROLLER.with(|c| c.set(controller).ok());
}

unsafe extern "C-unwind" fn poll(_timer: *mut CFRunLoopTimer, _: *mut c_void) {
    CONTROLLER.with(|c| c.get().map(|c| c.tick()));
}

/// Quantos itens há no histórico (0 com o clipboard desligado).
pub fn count() -> usize {
    CONTROLLER.with(|c| c.get().map_or(0, |c| c.ivars().store.borrow().items.len()))
}

/// Prévia de `n` itens a partir de `offset`, do mais recente para o mais antigo.
pub fn recent(offset: usize, n: usize) -> Vec<String> {
    CONTROLLER.with(|c| {
        c.get().map_or(Vec::new(), |c| c.ivars().store.borrow().items.iter().skip(offset).take(n).map(|t| preview(t)).collect())
    })
}

/// Põe o item de volta no pasteboard, sem colar.
/// `shown` é o texto que a linha clicada mostrava: se o histórico andou desde que a lista foi
/// desenhada (uma cópia nova empurra tudo), o índice aponta para outro item e nada é feito.
/// ponytail: confere pela prévia (200 caracteres); id por item se isso um dia confundir dois.
fn still_at(store: &Store, index: usize, shown: &str) -> bool {
    store.items.get(index).is_some_and(|text| preview(text) == shown)
}

/// Põe o item de volta no pasteboard, sem colar. `false` se a lista estava desatualizada.
pub fn copy(index: usize, shown: &str) -> bool {
    let text = CONTROLLER.with(|c| {
        let c = c.get()?;
        let store = c.ivars().store.borrow();
        still_at(&store, index, shown).then(|| store.items[index].clone())
    });
    text.map(|text| write(&text)).is_some()
}

/// Apaga o item. `false` se a lista estava desatualizada.
pub fn remove(index: usize, shown: &str) -> bool {
    CONTROLLER.with(|c| {
        c.get().is_some_and(|c| {
            let mut store = c.ivars().store.borrow_mut();
            let ok = still_at(&store, index, shown);
            if ok {
                store.remove(index);
            }
            ok
        })
    })
}

pub fn clear() {
    CONTROLLER.with(|c| c.get().map(|c| c.clear()));
}

pub fn paused() -> bool {
    CONTROLLER.with(|c| c.get().is_some_and(|c| c.ivars().paused.get()))
}

pub fn toggle_pause() {
    CONTROLLER.with(|c| c.get().map(|c| c.flip_pause()));
}

/// Abre ou fecha o painel. Chamado pelo event tap, que roda no run loop principal.
pub fn toggle() {
    CONTROLLER.with(|c| c.get().map(|c| c.toggle()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linha_desatualizada_nao_aponta_para_outro_item() {
        let path = std::env::temp_dir().join(format!("vupt-still-{}", std::process::id()));
        let mut store = Store::load(path.clone(), 10);
        store.push("senha antiga");
        let shown = preview("senha antiga");
        assert!(still_at(&store, 0, &shown));
        store.push("copiado depois");
        assert!(!still_at(&store, 0, &shown));
        assert!(!still_at(&store, 9, &shown));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn preview_em_uma_linha_e_cortado() {
        assert_eq!(super::preview("  a\n\tb  c "), "a b c");
        let long = super::preview(&"é".repeat(300));
        assert_eq!(long.chars().count(), 201);
        assert!(long.ends_with('…'));
    }
}
