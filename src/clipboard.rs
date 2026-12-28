//! Clipboard: vigia o pasteboard, guarda o histórico e mostra o painel de busca (⌘⇧V).

use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::Command;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication, NSBackingStoreType, NSBeep,
    NSBitmapImageFileType, NSBitmapImageRep, NSButton, NSColor, NSControl, NSControlStateValueOff,
    NSControlStateValueOn, NSControlTextEditingDelegate, NSEvent, NSEventModifierFlags, NSFont, NSImage, NSImageCell,
    NSLineBreakMode, NSMenu, NSMenuItem, NSPanel, NSPasteboard, NSPasteboardTypeFileURL, NSPasteboardTypePNG,
    NSPasteboardTypeString, NSPasteboardTypeTIFF, NSPasteboardWriting, NSScreen, NSScrollView, NSSearchField, NSSearchFieldDelegate, NSTableColumn, NSTableView, NSTableViewColumnAutoresizingStyle, NSTableViewDataSource,
    NSTextAlignment, NSTextField, NSTextFieldCell, NSTextFieldDelegate, NSTextView, NSView, NSWindowCollectionBehavior,
    NSWindowDelegate, NSWindowStyleMask, NSWindowTitleVisibility, NSWorkspace,
};
use objc2_core_foundation::{
    kCFRunLoopCommonModes, CFAbsoluteTimeGetCurrent, CFRunLoop, CFRunLoopTimer,
};
use objc2_core_graphics::{CGEvent, CGEventFlags, CGEventTapLocation};
use objc2_foundation::{
    ns_string, NSArray, NSData, NSDictionary, NSIndexSet, NSInteger, NSNotification, NSNumber, NSPoint, NSRect, NSSize, NSString,
    NSURL,
};

use crate::config;
use crate::store::{self, Kind, Store};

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
            self.value_at(row, &column.map(|c| c.identifier().to_string()).unwrap_or_default())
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
            press_paste();
        }

        /// ⌘P: fixa o item selecionado, ou solta se já estava fixado.
        #[unsafe(method(pinSelected:))]
        fn pin_selected(&self, _sender: Option<&AnyObject>) {
            let row = self.ivars().table.selectedRow();
            if let Some(index) = self.selected_index() {
                self.ivars().store.borrow_mut().toggle_pin(index);
                self.refilter();
                self.select(row);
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

    /// O que a célula mostra: a prévia, a miniatura ou o atalho da linha.
    fn value_at(&self, row: NSInteger, column: &str) -> Option<Retained<AnyObject>> {
        let ivars = self.ivars();
        let index = *ivars.shown.borrow().get(usize::try_from(row).ok()?)?;
        let store = ivars.store.borrow();
        let item = store.items.get(index)?;
        let text = match column {
            "miniatura" => {
                let image = match store::kind(item) {
                    Kind::Text(_) => return None,
                    // Só a miniatura (96 px) é aberta; o PNG inteiro fica no disco.
                    Kind::Image(name) => {
                        let thumb = store.image_path(name)?.with_extension("thumb.png");
                        NSImage::initByReferencingFile(NSImage::alloc(), &NSString::from_str(thumb.to_str()?))?
                    }
                    Kind::Files(paths) => NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(paths.first()?)),
                };
                return Some(Retained::into_super(Retained::into_super(image)));
            }
            "atalho" => {
                let key = if row < 9 { format!("⌘{}", row + 1) } else { String::new() };
                format!("{}{key}", if index < store.pinned { "fixo  " } else { "" })
            }
            _ => preview(item),
        };
        Some(Retained::into_super(Retained::into_super(NSString::from_str(&text))))
    }

    /// Índice, no store, do item da linha selecionada.
    fn selected_index(&self) -> Option<usize> {
        let row = usize::try_from(self.ivars().table.selectedRow()).ok()?;
        self.ivars().shown.borrow().get(row).copied()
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
            if let Some(index) = self.selected_index() {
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
        open_finder(&ivars.panel, &ivars.search);
    }

    /// Fecha o painel, põe o item no pasteboard e simula ⌘V no app em foco.
    fn paste_selected(&self) {
        let Some(item) = self.text_at(self.ivars().table.selectedRow()) else { return };
        if !write(&self.ivars().store.borrow(), &item) {
            NSBeep(); // a imagem ou o arquivo não está mais onde estava
            return;
        }
        self.ivars().panel.orderOut(None);
        self.paste_soon();
    }

    fn paste_soon(&self) {
        let delay = paste_delay(self.mtm());
        let _: () = unsafe {
            msg_send![self, performSelector: sel!(sendPaste), withObject: None::<&AnyObject>, afterDelay: delay]
        };
    }

    /// Troca o que está copiado pelo mesmo texto sem formatação e cola.
    fn paste_plain(&self) {
        let ivars = self.ivars();
        self.tick(); // o que acabou de ser copiado ainda pode não ter entrado no histórico
        let pasteboard = NSPasteboard::generalPasteboard();
        let Some(text) = pasteboard.stringForType(unsafe { NSPasteboardTypeString }) else {
            NSBeep(); // imagem ou nada copiado
            return;
        };
        // Uma senha continua marcada como senha depois da troca.
        let marks: Vec<_> = SECRET_TYPES
            .iter()
            .map(|name| NSString::from_str(name))
            .filter(|name| pasteboard.types().is_some_and(|types| types.containsObject(name)))
            .collect();
        pasteboard.clearContents();
        pasteboard.setString_forType(&text, unsafe { NSPasteboardTypeString });
        for mark in &marks {
            pasteboard.setString_forType(ns_string!(""), mark);
        }
        // Não é uma cópia nova: o histórico já decidiu se guardava ou não.
        ivars.change_count.set(pasteboard.changeCount());
        self.paste_soon();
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
        // Lê o conteúdo antes de checar as marcas: se ele mudar no meio, o contador muda e
        // descartamos, em vez de gravar algo conferido contra as marcas de outro.
        let Some(copied) = read(&pasteboard) else { return };
        let secret = config::get().ignore_concealed && pasteboard.types().is_none_or(|types| {
            types.iter().any(|t| SECRET_TYPES.contains(&t.to_string().as_str()))
        });
        let from_ignored = pasteboard
            .stringForType(ns_string!("org.nspasteboard.source"))
            .is_some_and(|id| is_ignored(&id.to_string()));
        if secret || from_ignored || pasteboard.changeCount() != count {
            return; // se mudou no meio, o próximo tick confere de novo
        }
        // Só depois de passar pelo filtro de segredos é que a imagem vai para o disco.
        let item = match copied {
            Copied::Files(paths) => store::files(&paths),
            Copied::Text(text) => store::text(&text),
            Copied::Image(png) => {
                let store = ivars.store.borrow();
                let Some(item) = store.save_image(&png.to_vec()) else { return };
                if let Kind::Image(name) = store::kind(&item) {
                    store.image_path(name).map(make_thumb);
                }
                item
            }
        };
        if ivars.store.borrow_mut().push(&item) && ivars.panel.isVisible() {
            self.refilter();
        }
    }
}

enum Copied {
    Files(Vec<String>),
    Text(String),
    Image(Retained<NSData>),
}

/// O que há no pasteboard, na ordem do que vale guardar: arquivo, texto, imagem.
/// ponytail: quando o app oferece texto e imagem juntos (célula de planilha, imagem de página
/// web com o endereço), fica o texto.
fn read(pasteboard: &NSPasteboard) -> Option<Copied> {
    if let Some(items) = pasteboard.pasteboardItems() {
        let paths: Vec<String> = items
            .iter()
            .filter_map(|item| {
                let url = item.stringForType(unsafe { NSPasteboardTypeFileURL })?;
                Some(NSURL::URLWithString(&url)?.path()?.to_string())
            })
            .collect();
        if !paths.is_empty() {
            return Some(Copied::Files(paths));
        }
    }
    if let Some(text) = pasteboard.stringForType(unsafe { NSPasteboardTypeString }) {
        return Some(Copied::Text(text.to_string()));
    }
    // PNG como veio (captura de tela, navegador); TIFF (Pré-Visualização) vira PNG.
    pasteboard
        .dataForType(unsafe { NSPasteboardTypePNG })
        .or_else(|| {
            let tiff = pasteboard.dataForType(unsafe { NSPasteboardTypeTIFF })?;
            if tiff.len() > 4 * store::MAX_IMAGE_BYTES {
                return None; // nem tenta converter: travaria o app por nada
            }
            let (width, height, depth) = image_size(&tiff)?;
            if !store::fits_decoded(width, height, depth) {
                return None;
            }
            unsafe {
                NSBitmapImageRep::imageRepWithData(&tiff)?
                    .representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
            }
        })
        .filter(|png| png.len() <= store::MAX_IMAGE_BYTES)
        .map(Copied::Image)
}

#[link(name = "ImageIO", kind = "framework")]
extern "C" {
    fn CGImageSourceCreateWithData(data: *const NSData, options: *const c_void) -> *mut AnyObject;
    fn CGImageSourceCopyPropertiesAtIndex(source: *mut AnyObject, index: usize, options: *const c_void) -> *mut NSDictionary<NSString, AnyObject>;
}

/// Largura, altura e bits por canal, lidos do cabeçalho: a imagem não é aberta.
fn image_size(data: &NSData) -> Option<(u64, u64, u64)> {
    // SAFETY: NSData e NSDictionary são os mesmos objetos que CFData e CFDictionary; as duas
    // funções devolvem uma referência nossa (Create/Copy) ou nulo, e `from_raw` a assume.
    let props = unsafe {
        let source = Retained::from_raw(CGImageSourceCreateWithData(data, std::ptr::null()))?;
        Retained::from_raw(CGImageSourceCopyPropertiesAtIndex(Retained::as_ptr(&source).cast_mut(), 0, std::ptr::null()))?
    };
    let number = |key: &NSString| props.objectForKey(key)?.downcast_ref::<NSNumber>().map(|n| n.as_u64());
    Some((number(ns_string!("PixelWidth"))?, number(ns_string!("PixelHeight"))?, number(ns_string!("Depth"))?))
}

/// Miniatura para a lista, feita pelo `sips` do sistema, fora da thread principal.
fn make_thumb(png: PathBuf) {
    let thumb = png.with_extension("thumb.png");
    if !thumb.exists() {
        std::thread::spawn(move || Command::new("/usr/bin/sips").args(["-Z", "96"]).arg(&png).arg("--out").arg(&thumb).output());
    }
}

/// Põe o item no pasteboard. O watcher vê essa escrita e sobe o item para o topo do histórico.
/// `false` se a imagem ou algum dos arquivos não existe mais.
fn write(store: &Store, item: &str) -> bool {
    let pasteboard = NSPasteboard::generalPasteboard();
    match store::kind(item) {
        Kind::Text(text) => {
            pasteboard.clearContents();
            pasteboard.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString })
        }
        Kind::Image(name) => {
            let Some(png) = store.image_path(name).and_then(|path| std::fs::read(path).ok()) else { return false };
            pasteboard.clearContents();
            pasteboard.setData_forType(Some(&NSData::with_bytes(&png)), unsafe { NSPasteboardTypePNG })
        }
        Kind::Files(paths) => {
            if !paths.iter().all(|path| Path::new(path).exists()) {
                return false;
            }
            let urls: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = paths
                .iter()
                .map(|path| ProtocolObject::from_retained(NSURL::fileURLWithPath(&NSString::from_str(path))))
                .collect();
            pasteboard.clearContents();
            pasteboard.writeObjects(&NSArray::from_retained_slice(&urls))
        }
    }
}

fn is_ignored(bundle_id: &str) -> bool {
    config::get().ignore_apps.iter().any(|app| app == bundle_id)
}

/// Uma linha para a lista: sem quebras e sem o texto inteiro.
fn preview(item: &str) -> String {
    let line = store::label(item).split_whitespace().collect::<Vec<_>>().join(" ");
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

/// Mostra um painel de busca no meio da tela em uso.
pub fn open_finder(panel: &NSPanel, search: &NSSearchField) {
    let mtm = panel.mtm();
    // No meio da tela onde o mouse está, um pouco acima do centro.
    let mouse = NSEvent::mouseLocation();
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
            panel.setFrameOrigin(NSPoint::new(
                f.origin.x + (f.size.width - WIDTH) / 2.0,
                f.origin.y + (f.size.height - HEIGHT) * 0.6,
            ));
        }
        None => panel.center(),
    }
    // Painel não ativável: recebe teclado sem tirar o app atual da frente.
    panel.makeKeyAndOrderFront(None);
    panel.makeFirstResponder(Some(search));
}

/// Simula o ⌘V no app em foco.
pub fn press_paste() {
    for down in [true, false] {
        let event = CGEvent::new_keyboard_event(None, KEY_V as u16, down);
        CGEvent::set_flags(event.as_deref(), CGEventFlags::MaskCommand);
        CGEvent::post(CGEventTapLocation::HIDEventTap, event.as_deref());
    }
}

/// Quanto esperar antes do ⌘V. Se o próprio Vupt está na frente (painel principal aberto),
/// devolve antes o foco ao app de trás; senão o ⌘V cairia no Vupt.
pub fn paste_delay(mtm: MainThreadMarker) -> f64 {
    let app = NSApplication::sharedApplication(mtm);
    if app.isActive() {
        app.hide(None);
        0.25
    } else {
        0.05
    }
}

/// Um painel de busca escondido: campo em cima, lista no meio (colunas texto, miniatura e
/// atalho) e as teclas no rodapé. Serve ao histórico e à paleta de comandos.
pub fn finder(
    mtm: MainThreadMarker,
    placeholder: &NSString,
    keys: &NSString,
) -> (Retained<NSPanel>, Retained<NSSearchField>, Retained<NSTableView>) {
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, HEIGHT));
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::NonactivatingPanel
        | NSWindowStyleMask::FullSizeContentView;
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        mtm.alloc(),
        frame,
        style,
        NSBackingStoreType::Buffered,
        std::env::var_os("VUPT_SNAPSHOT").is_none(), // só cria a superfície de vídeo quando a janela aparece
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
    search.setPlaceholderString(Some(placeholder));
    search.setFont(Some(&NSFont::systemFontOfSize(15.0)));

    let list = NSRect::new(NSPoint::new(8.0, FOOT_AREA), NSSize::new(WIDTH - 16.0, HEIGHT - SEARCH_AREA - FOOT_AREA));
    // A tabela vive dentro da rolagem: começa no zero dela, não na posição da janela.
    let table = NSTableView::initWithFrame(mtm.alloc(), NSRect::new(NSPoint::new(0.0, 0.0), list.size));
    // Sobra ou falta de largura (as margens do estilo da tabela) sai da coluna do texto, nunca do atalho.
    table.setColumnAutoresizingStyle(NSTableViewColumnAutoresizingStyle::FirstColumnOnlyAutoresizingStyle);
    for (id, width) in [(ns_string!("texto"), WIDTH - 182.0), (ns_string!("miniatura"), 52.0), (ns_string!("atalho"), 70.0)] {
        let column = NSTableColumn::initWithIdentifier(mtm.alloc(), id);
        column.setWidth(width);
        column.setEditable(false);
        if width == 52.0 {
            // Miniatura da imagem ou ícone do arquivo; vazia nas linhas de texto.
            unsafe { column.setDataCell(&NSImageCell::new(mtm)) };
            table.addTableColumn(&column);
            continue;
        }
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
    table.sizeToFit();

    let foot = NSTextField::labelWithString(
        keys,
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
    (panel, search, table)
}

/// Monta o painel uma vez (fica escondido), liga o watcher e põe os itens no menu.
pub fn init(mtm: MainThreadMarker, menu: &NSMenu) {
    let poll_secs = config::get().poll_secs;
    let (panel, search, table) = finder(
        mtm,
        ns_string!("Buscar no que você copiou"),
        ns_string!("↩ ou clique cola   ·   ⌘1–9 cola direto   ·   ⌘P fixa   ·   ⌘⌫ apaga   ·   esc fecha"),
    );
    let content = panel.contentView().expect("painel sem contentView");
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
    let pin_key = NSButton::initWithFrame(mtm.alloc(), NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)));
    pin_key.setKeyEquivalent(ns_string!("p"));
    pin_key.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
    content.addSubview(&pin_key);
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
        pin_key.setTarget(Some(&controller));
        pin_key.setAction(Some(sel!(pinSelected:)));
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

/// Quantos itens estão fixados: são os primeiros da lista.
pub fn pinned() -> usize {
    CONTROLLER.with(|c| c.get().map_or(0, |c| c.ivars().store.borrow().pinned))
}

/// O painel de busca já preenchido, só para a imagem de conferência.
pub fn snapshot_view() -> Option<Retained<NSView>> {
    CONTROLLER.with(|c| {
        let c = c.get()?;
        c.refilter();
        // Fora da tela o fundo da janela não é desenhado: pinta o da lista para o texto claro aparecer.
        if let Some(scroll) = c.ivars().table.enclosingScrollView() {
            scroll.setBackgroundColor(&NSColor::colorWithSRGBRed_green_blue_alpha(0.067, 0.067, 0.075, 1.0));
            scroll.setDrawsBackground(true);
            scroll.tile();
        }
        c.ivars().panel.contentView()
    })
}

/// Identidade e prévia de `n` itens a partir de `offset`: os fixados, depois do mais recente para o mais antigo.
pub fn recent(offset: usize, n: usize) -> Vec<(u64, String)> {
    CONTROLLER.with(|c| {
        c.get().map_or(Vec::new(), |c| c.ivars().store.borrow().items.iter().skip(offset).take(n).map(|t| (store::id(t), preview(t))).collect())
    })
}

/// `shown` é a identidade do item que a linha clicada mostrava: se o histórico andou desde que a lista foi
/// desenhada (uma cópia nova empurra tudo), o índice aponta para outro item e nada é feito.
fn still_at(store: &Store, index: usize, shown: u64) -> bool {
    store.items.get(index).is_some_and(|item| store::id(item) == shown)
}

/// Põe o item de volta no pasteboard, sem colar. `false` se a lista estava desatualizada
/// ou se a imagem ou o arquivo não existe mais.
pub fn copy(index: usize, shown: u64) -> bool {
    CONTROLLER.with(|c| {
        c.get().is_some_and(|c| {
            let store = c.ivars().store.borrow();
            still_at(&store, index, shown) && write(&store, &store.items[index])
        })
    })
}

fn change(index: usize, shown: u64, act: fn(&mut Store, usize)) -> bool {
    CONTROLLER.with(|c| {
        c.get().is_some_and(|c| {
            let mut store = c.ivars().store.borrow_mut();
            let ok = still_at(&store, index, shown);
            if ok {
                act(&mut store, index);
            }
            ok
        })
    })
}

/// Apaga o item. `false` se a lista estava desatualizada.
pub fn remove(index: usize, shown: u64) -> bool {
    change(index, shown, Store::remove)
}

/// Fixa o item, ou solta se já estava fixado. `false` se a lista estava desatualizada.
pub fn pin(index: usize, shown: u64) -> bool {
    change(index, shown, Store::toggle_pin)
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

pub fn paste_plain() {
    CONTROLLER.with(|c| c.get().map(|c| c.paste_plain()));
}

/// Cola o item `index`, se ele ainda for o que a lista mostrava.
pub fn paste_item(index: usize, shown: u64) {
    if copy(index, shown) {
        CONTROLLER.with(|c| c.get().map(|c| c.paste_soon()));
    } else {
        NSBeep();
    }
}

/// Abre ou fecha o painel. Chamado pelo atalho, no run loop principal.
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
        let shown = store::id("senha antiga");
        assert!(still_at(&store, 0, shown));
        store.push("copiado depois");
        assert!(!still_at(&store, 0, shown));
        assert!(!still_at(&store, 9, shown));
        // Mesma prévia, itens diferentes: nomes iguais em pastas diferentes.
        let (a, b) = ("\u{1f}/a/nota.pdf", "\u{1f}/b/nota.pdf");
        store.push(a);
        assert!(preview(a) == preview(b) && !still_at(&store, 0, store::id(b)));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn tamanho_da_imagem_sem_abrir() {
        let png = NSData::with_bytes(include_bytes!("../brand/icons/png/vupt-1024.png"));
        let tiff = NSBitmapImageRep::imageRepWithData(&png).unwrap().TIFFRepresentation().unwrap();
        assert_eq!(image_size(&tiff), Some((1024, 1024, 8)));
        assert_eq!(image_size(&NSData::with_bytes(b"nada")), None);
    }

    #[test]
    fn preview_em_uma_linha_e_cortado() {
        assert_eq!(super::preview("  a\n\tb  c "), "a b c");
        let long = super::preview(&"é".repeat(300));
        assert_eq!(long.chars().count(), 201);
        assert!(long.ends_with('…'));
    }
}
