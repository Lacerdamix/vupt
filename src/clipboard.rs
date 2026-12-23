//! Clipboard: vigia o pasteboard, guarda o histórico e mostra o painel de busca (⌘⇧V).

use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::c_void;
use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSControl, NSControlStateValueOff, NSControlStateValueOn,
    NSControlTextEditingDelegate, NSMenu, NSMenuItem, NSPanel, NSPasteboard,
    NSPasteboardTypeString, NSScrollView, NSSearchField, NSSearchFieldDelegate, NSTableColumn,
    NSTableView, NSTableViewDataSource, NSTextFieldDelegate, NSTextView,
    NSWindowCollectionBehavior, NSWindowDelegate, NSWindowStyleMask, NSWindowTitleVisibility,
    NSWorkspace,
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

const WIDTH: f64 = 560.0;
const HEIGHT: f64 = 380.0;
const SEARCH_AREA: f64 = 48.0;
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
            _column: Option<&NSTableColumn>,
            row: NSInteger,
        ) -> Option<Retained<AnyObject>> {
            self.preview_at(row)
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
        #[unsafe(method(rowDoubleClicked:))]
        fn row_double_clicked(&self, _sender: Option<&AnyObject>) {
            self.paste_selected();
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
        fn toggle_pause(&self, sender: &NSMenuItem) {
            let paused = !self.ivars().paused.get();
            self.ivars().paused.set(paused);
            sender.setState(if paused { NSControlStateValueOn } else { NSControlStateValueOff });
        }

        #[unsafe(method(clearHistory:))]
        fn clear_history(&self, _sender: Option<&AnyObject>) {
            self.ivars().store.borrow_mut().clear();
            self.refilter();
        }
    }
);

impl Controller {
    fn preview_at(&self, row: NSInteger) -> Option<Retained<AnyObject>> {
        let text = NSString::from_str(&preview(&self.text_at(row)?));
        Some(Retained::into_super(Retained::into_super(text)))
    }

    fn handle_command(&self, command: Sel) -> bool {
        if command == sel!(moveDown:) {
            self.move_selection(1);
        } else if command == sel!(moveUp:) {
            self.move_selection(-1);
        } else if command == sel!(insertNewline:) {
            self.paste_selected();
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
        ivars.panel.center();
        // Painel não ativável: recebe teclado sem tirar o app atual da frente.
        ivars.panel.makeKeyAndOrderFront(None);
        ivars.panel.makeFirstResponder(Some(&ivars.search));
    }

    /// Fecha o painel, põe o item no pasteboard e simula ⌘V no app em foco.
    fn paste_selected(&self) {
        let Some(text) = self.text_at(self.ivars().table.selectedRow()) else { return };
        self.ivars().panel.orderOut(None);
        let pasteboard = NSPasteboard::generalPasteboard();
        pasteboard.clearContents();
        pasteboard.setString_forType(&NSString::from_str(&text), unsafe { NSPasteboardTypeString });
        // O watcher vai ver essa escrita e subir o item para o topo, que é o que queremos.
        let _: () = unsafe {
            msg_send![self, performSelector: sel!(sendPaste), withObject: None::<&AnyObject>, afterDelay: 0.05f64]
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
        false,
    );
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setFloatingPanel(true);
    panel.setHidesOnDeactivate(false); // o app nunca fica ativo; sem isto o painel não aparece
    panel.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    panel.setTitlebarAppearsTransparent(true);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );

    let search = NSSearchField::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(12.0, HEIGHT - 38.0), NSSize::new(WIDTH - 24.0, 28.0)),
    );
    search.setPlaceholderString(Some(ns_string!("Buscar no histórico")));

    let table = NSTableView::initWithFrame(mtm.alloc(), frame);
    let column = NSTableColumn::initWithIdentifier(mtm.alloc(), ns_string!("texto"));
    column.setWidth(WIDTH - 20.0);
    column.setEditable(false);
    table.addTableColumn(&column);
    table.setHeaderView(None);
    table.setRowHeight(24.0);

    let scroll = NSScrollView::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, HEIGHT - SEARCH_AREA)),
    );
    scroll.setHasVerticalScroller(true);
    scroll.setDocumentView(Some(&table));

    let content = panel.contentView().expect("painel sem contentView");
    content.addSubview(&search);
    content.addSubview(&scroll);

    let this = mtm.alloc::<Controller>().set_ivars(Ivars {
        panel,
        search,
        table,
        store: RefCell::new(Store::load(history_path(), config::get().max_items)),
        shown: RefCell::new(Vec::new()),
        change_count: Cell::new(NSPasteboard::generalPasteboard().changeCount()),
        paused: Cell::new(false),
        ignored_front: Cell::new(false),
    });
    let controller: Retained<Controller> = unsafe { msg_send![super(this), init] };

    let ivars = controller.ivars();
    unsafe {
        ivars.table.setDataSource(Some(ProtocolObject::from_ref(&*controller)));
        ivars.table.setTarget(Some(&controller));
        ivars.table.setDoubleAction(Some(sel!(rowDoubleClicked:)));
        ivars.search.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    }
    ivars.panel.setDelegate(Some(ProtocolObject::from_ref(&*controller)));

    menu.addItem(&menu_item(mtm, ns_string!("Pausar clipboard"), sel!(togglePause:), &controller));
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

/// Abre ou fecha o painel. Chamado pelo event tap, que roda no run loop principal.
pub fn toggle() {
    CONTROLLER.with(|c| c.get().map(|c| c.toggle()));
}

#[cfg(test)]
mod tests {
    #[test]
    fn preview_em_uma_linha_e_cortado() {
        assert_eq!(super::preview("  a\n\tb  c "), "a b c");
        let long = super::preview(&"é".repeat(300));
        assert_eq!(long.chars().count(), 201);
        assert!(long.ends_with('…'));
    }
}
