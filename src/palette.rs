//! Paleta de comandos (⌘⇧K): digita e abre app, troca de janela, cola um trecho pronto ou um item
//! do histórico, encerra um app ou manda o Vupt fazer algo. A lista só existe com ela aberta.

use std::cell::RefCell;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplicationActivationPolicy, NSBeep, NSColor, NSControl, NSControlTextEditingDelegate, NSPanel, NSPasteboard,
    NSPasteboardTypeString, NSRunningApplication, NSSearchField, NSSearchFieldDelegate, NSTableColumn, NSTableView,
    NSTableViewDataSource, NSTextFieldDelegate, NSTextView, NSView, NSWindowDelegate, NSWorkspace,
};
use objc2_foundation::{ns_string, NSFileManager, NSIndexSet, NSInteger, NSNotification, NSString, NSURL};

use crate::switcher::{self, Place, Win};
use crate::{clipboard, config, sys, window};

const SNIPPETS_HELP: &str = "Trechos prontos do Vupt. Cada trecho começa com uma linha \"# nome\" e vai até a próxima.
Abra a paleta (⌘⇧K), digite o nome e aperte ↩ para colar. Não guarde senhas aqui: é texto comum.

# Exemplo de assinatura
Abraço,
Seu nome
";

enum Act {
    Plain,
    Pause,
    Arrange(Place),
    Awake(bool, Option<u32>),
    Caches,
    EditSnippets,
    OpenVupt,
    Window(Win),
    App(PathBuf),
    Snippet(String),
    /// Posição no histórico e a identidade do item que a linha mostrava.
    Clip(usize, u64),
    Quit(Retained<NSRunningApplication>),
}

struct Entry {
    title: String,
    /// O que aparece à direita: diz o que o Enter vai fazer.
    kind: &'static str,
    /// Título e outros nomes, sem acento e em minúsculas.
    hay: String,
    act: Act,
}

impl Entry {
    fn new(title: impl Into<String>, kind: &'static str, act: Act) -> Entry {
        let title = title.into();
        Entry { hay: fold(&title), title, kind, act }
    }
}

/// Minúsculas e sem os acentos do português: "historico" acha "Histórico".
fn fold(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'ê' | 'è' => 'e',
            'í' => 'i',
            'ó' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ü' => 'u',
            'ç' => 'c',
            c => c,
        })
        .collect()
}

/// Quão bem o texto atende a busca (menor é melhor); `None` se faltar alguma palavra.
fn rank(hay: &str, query: &str) -> Option<u8> {
    if !query.split_whitespace().all(|word| hay.contains(word)) {
        return None;
    }
    let query = query.trim();
    Some(match () {
        _ if hay.starts_with(query) => 0,
        _ if hay.split(|c: char| !c.is_alphanumeric()).any(|word| word.starts_with(query)) => 1,
        _ => 2,
    })
}

/// Os trechos do arquivo: linha "# nome" e o texto até o próximo "# ".
fn parse_snippets(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        if let Some(name) = line.strip_prefix("# ") {
            out.push((name.trim().to_string(), String::new()));
        } else if let Some((_, body)) = out.last_mut() {
            body.push_str(line);
            body.push('\n');
        }
    }
    for (_, body) in &mut out {
        *body = body.trim_matches('\n').to_string();
    }
    out.retain(|(name, body)| !name.is_empty() && !body.is_empty());
    out
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

fn snippets_path() -> PathBuf {
    home().join(".config/vupt/trechos.md")
}

fn open_path(path: &Path) {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    if !NSWorkspace::sharedWorkspace().openURL(&url) {
        NSBeep();
    }
}

/// Os .app instalados, com o nome que o Finder mostra.
/// ponytail: só o primeiro nível destas pastas; app dentro de subpasta não aparece.
fn apps() -> Vec<Entry> {
    let dirs = [
        PathBuf::from("/Applications"),
        PathBuf::from("/Applications/Utilities"),
        PathBuf::from("/System/Applications"),
        PathBuf::from("/System/Applications/Utilities"),
        PathBuf::from("/System/Cryptexes/App/System/Applications"), // Safari
        home().join("Applications"),
    ];
    let files = NSFileManager::defaultManager();
    let mut out: Vec<Entry> = dirs
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flat_map(|entries| entries.flatten())
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "app"))
        .map(|path| {
            let shown = files.displayNameAtPath(&NSString::from_str(&path.to_string_lossy())).to_string();
            let stem = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
            let mut entry = Entry::new(shown.trim_end_matches(".app"), "Abrir", Act::App(path));
            entry.hay = format!("{} {}", entry.hay, fold(&stem)); // acha também pelo nome em inglês
            entry
        })
        .collect();
    out.sort_by(|a, b| a.hay.cmp(&b.hay));
    out.dedup_by(|a, b| a.hay == b.hay);
    out
}

/// Tudo o que a paleta oferece agora, na ordem em que aparece com a busca vazia.
fn entries() -> Vec<Entry> {
    let act = |title: &str, act| Entry::new(title, "Vupt", act);
    let mut out: Vec<Entry> = switcher::windows().into_iter().map(|win| Entry::new(win.text(), "Janela", Act::Window(win))).collect();
    let snippets = std::fs::read_to_string(snippets_path()).unwrap_or_default();
    out.extend(parse_snippets(&snippets).into_iter().map(|(name, body)| {
        let mut entry = Entry::new(name, "Trecho", Act::Snippet(body));
        entry.hay.push_str(" trecho");
        entry
    }));
    if config::get().clipboard_enabled {
        out.push(act("Colar sem formatação", Act::Plain));
        out.push(act(if clipboard::paused() { "Retomar o clipboard" } else { "Pausar o clipboard" }, Act::Pause));
    }
    for (title, place) in [
        ("Janela na metade esquerda", Place::Left),
        ("Janela na metade direita", Place::Right),
        ("Janela na tela toda", Place::Full),
        ("Janela para o outro monitor", Place::NextScreen),
    ] {
        out.push(act(title, Act::Arrange(place)));
    }
    if sys::awake().is_some() {
        out.push(act("Deixar o Mac dormir de novo", Act::Awake(false, None)));
    } else {
        out.push(act("Manter o Mac acordado por 1 hora", Act::Awake(true, Some(3600))));
        out.push(act("Manter o Mac acordado até eu desligar", Act::Awake(true, None)));
    }
    out.push(act("Limpar caches (escolher o que vai para a Lixeira)", Act::Caches));
    out.push(act("Editar trechos prontos", Act::EditSnippets));
    out.push(act("Abrir o Vupt", Act::OpenVupt));
    out.extend(apps());
    let me = std::process::id() as i32;
    for app in NSWorkspace::sharedWorkspace().runningApplications().iter() {
        if app.activationPolicy() == NSApplicationActivationPolicy::Regular && app.processIdentifier() != me {
            let name = app.localizedName().map(|n| n.to_string()).unwrap_or_default();
            out.push(Entry::new(format!("Encerrar {name}"), "Encerrar", Act::Quit(app)));
        }
    }
    let clips = clipboard::recent(0, clipboard::count());
    out.extend(clips.into_iter().enumerate().map(|(i, (id, text))| Entry::new(text, "Colar", Act::Clip(i, id))));
    out
}

thread_local! {
    /// Só existe com a paleta aberta: fechada, ela não segura memória de vídeo.
    static CONTROLLER: RefCell<Option<Retained<Controller>>> = const { RefCell::new(None) };
}

struct Ivars {
    panel: Retained<NSPanel>,
    search: Retained<NSSearchField>,
    table: Retained<NSTableView>,
    entries: RefCell<Vec<Entry>>,
    /// Índices de `entries` que passam na busca, na ordem mostrada.
    shown: RefCell<Vec<usize>>,
}

define_class!(
    // SAFETY: NSObject não tem exigências de subclasse e Controller não implementa Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "VuptPaletteController"]
    #[ivars = Ivars]
    struct Controller;

    unsafe impl NSObjectProtocol for Controller {}

    unsafe impl NSTableViewDataSource for Controller {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn number_of_rows(&self, _table: &NSTableView) -> NSInteger {
            self.ivars().shown.borrow().len() as NSInteger
        }

        #[unsafe(method_id(tableView:objectValueForTableColumn:row:))]
        fn object_value(&self, _table: &NSTableView, column: Option<&NSTableColumn>, row: NSInteger) -> Option<Retained<AnyObject>> {
            self.value_at(row, &column.map(|c| c.identifier().to_string()).unwrap_or_default())
        }
    }

    unsafe impl NSControlTextEditingDelegate for Controller {
        #[unsafe(method(controlTextDidChange:))]
        fn text_changed(&self, _notification: &NSNotification) {
            self.refilter();
        }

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
            self.discard_later();
        }
    }

    impl Controller {
        #[unsafe(method(discard))]
        fn discard(&self) {
            if !self.ivars().panel.isVisible() {
                CONTROLLER.with(|c| c.take());
            }
        }

        #[unsafe(method(rowClicked:))]
        fn row_clicked(&self, _sender: Option<&AnyObject>) {
            self.run(self.ivars().table.clickedRow());
        }

        #[unsafe(method(sendPaste))]
        fn send_paste(&self) {
            clipboard::press_paste();
        }
    }
);

impl Controller {
    fn handle_command(&self, command: Sel) -> bool {
        let row = self.ivars().table.selectedRow();
        if command == sel!(moveDown:) {
            self.select(row + 1);
        } else if command == sel!(moveUp:) {
            self.select(row - 1);
        } else if command == sel!(insertNewline:) {
            self.run(row);
        } else if command == sel!(cancelOperation:) {
            self.close();
        } else {
            return false;
        }
        true
    }

    fn value_at(&self, row: NSInteger, column: &str) -> Option<Retained<AnyObject>> {
        let ivars = self.ivars();
        let index = *ivars.shown.borrow().get(usize::try_from(row).ok()?)?;
        let entries = ivars.entries.borrow();
        let entry = entries.get(index)?;
        let text = match column {
            "miniatura" => {
                let Act::App(path) = &entry.act else { return None };
                let icon = NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(&path.to_string_lossy()));
                return Some(Retained::into_super(Retained::into_super(icon)));
            }
            "atalho" => entry.kind,
            _ => &entry.title,
        };
        Some(Retained::into_super(Retained::into_super(NSString::from_str(text))))
    }

    fn select(&self, row: NSInteger) {
        let table = &self.ivars().table;
        if row >= 0 && row < self.ivars().shown.borrow().len() as NSInteger {
            table.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row as usize), false);
            table.scrollRowToVisible(row);
        }
    }

    fn refilter(&self) {
        let ivars = self.ivars();
        let query = fold(&ivars.search.stringValue().to_string());
        let empty = query.trim().is_empty();
        let mut found: Vec<(u8, usize)> = ivars
            .entries
            .borrow()
            .iter()
            .enumerate()
            // Sem busca, a lista fica curta: apps, histórico e encerrar só aparecem ao digitar.
            .filter(|(_, e)| !empty || !matches!(e.act, Act::App(_) | Act::Clip(..) | Act::Quit(_)))
            .filter_map(|(i, e)| Some((rank(&e.hay, &query)?, i)))
            .collect();
        found.sort(); // empate: a ordem de `entries`
        *ivars.shown.borrow_mut() = found.into_iter().map(|(_, i)| i).collect();
        ivars.table.reloadData();
        self.select(0);
    }

    fn open(&self) {
        let ivars = self.ivars();
        ivars.search.setStringValue(ns_string!(""));
        ivars.entries.replace(entries());
        self.refilter();
        clipboard::open_finder(&ivars.panel, &ivars.search);
    }

    /// Solta o painel fora desta chamada, que ainda usa `self`. O pedido segura o objeto até rodar.
    fn discard_later(&self) {
        let _: () = unsafe {
            msg_send![self, performSelector: sel!(discard), withObject: None::<&AnyObject>, afterDelay: 0.5f64]
        };
    }

    /// Fecha e solta a lista.
    fn close(&self) -> Vec<Entry> {
        let ivars = self.ivars();
        ivars.panel.orderOut(None);
        ivars.shown.take();
        let entries = ivars.entries.take();
        ivars.table.reloadData();
        self.discard_later();
        entries
    }

    fn run(&self, row: NSInteger) {
        let index = usize::try_from(row).ok().and_then(|row| self.ivars().shown.borrow().get(row).copied());
        let Some(index) = index else { return };
        let entry = self.close().swap_remove(index);
        match entry.act {
            Act::Plain => clipboard::paste_plain(),
            Act::Pause => clipboard::toggle_pause(),
            Act::Arrange(place) => switcher::arrange(place),
            Act::Awake(true, secs) => {
                if !sys::keep_awake(secs) {
                    NSBeep();
                }
            }
            Act::Awake(false, _) => sys::let_sleep(),
            Act::Caches => window::show_storage(),
            Act::EditSnippets => edit_snippets(),
            Act::OpenVupt => window::show(),
            Act::Window(win) => win.focus(),
            Act::App(path) => open_path(&path),
            Act::Snippet(text) => self.paste(&text),
            Act::Clip(index, id) => clipboard::paste_item(index, id),
            // Pedido normal de sair: o app ainda pode perguntar se salva.
            Act::Quit(app) => {
                app.terminate();
            }
        }
    }

    fn paste(&self, text: &str) {
        let pasteboard = NSPasteboard::generalPasteboard();
        pasteboard.clearContents();
        pasteboard.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString });
        // Passageiro: o trecho já está no arquivo, não precisa entrar no histórico.
        pasteboard.setString_forType(ns_string!(""), ns_string!("org.nspasteboard.TransientType"));
        let delay = clipboard::paste_delay(self.mtm());
        let _: () = unsafe {
            msg_send![self, performSelector: sel!(sendPaste), withObject: None::<&AnyObject>, afterDelay: delay]
        };
    }
}

/// Abre o arquivo de trechos no editor da pessoa; na primeira vez, cria com um exemplo.
fn edit_snippets() {
    let path = snippets_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // create_new: nunca escreve por cima do que já existe. Só o dono lê.
    if let Ok(mut file) = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path) {
        let _ = file.write_all(SNIPPETS_HELP.as_bytes());
    }
    open_path(&path);
}

/// O painel, montado na primeira vez que alguém o abre.
fn controller() -> Retained<Controller> {
    CONTROLLER.with(|c| {
        c.borrow_mut().get_or_insert_with(|| {
            let mtm = MainThreadMarker::new().expect("a paleta roda na thread principal");
            let (panel, search, table) = clipboard::finder(
                mtm,
                ns_string!("Abrir app, trocar de janela, colar, encerrar…"),
                ns_string!("↑↓ escolhe   ·   ↩ ou clique faz   ·   esc fecha"),
            );
            let this = mtm.alloc::<Controller>().set_ivars(Ivars {
                panel,
                search,
                table,
                entries: RefCell::default(),
                shown: RefCell::default(),
            });
            let controller: Retained<Controller> = unsafe { msg_send![super(this), init] };
            let ivars = controller.ivars();
            unsafe {
                ivars.table.setDataSource(Some(ProtocolObject::from_ref(&*controller)));
                ivars.table.setTarget(Some(&controller));
                ivars.table.setAction(Some(sel!(rowClicked:)));
                ivars.search.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
            }
            ivars.panel.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
            controller
        })
        .clone()
    })
}

/// Abre ou fecha. Chamado pelo atalho.
pub fn toggle() {
    let c = controller();
    if c.ivars().panel.isVisible() {
        c.close();
    } else {
        c.open();
    }
}

/// A paleta com `query` digitada, só para a imagem de conferência.
pub fn snapshot_view(query: &str) -> Option<Retained<NSView>> {
    let c = controller();
    let ivars = c.ivars();
    ivars.search.setStringValue(&NSString::from_str(query));
    ivars.entries.replace(entries());
    c.refilter();
    if let Some(scroll) = ivars.table.enclosingScrollView() {
        scroll.setBackgroundColor(&NSColor::colorWithSRGBRed_green_blue_alpha(0.067, 0.067, 0.075, 1.0));
        scroll.setDrawsBackground(true);
        scroll.tile();
    }
    ivars.panel.contentView()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trechos_do_arquivo() {
        let found = parse_snippets("ajuda ignorada\n# Oi\n\nOlá,\n\ntudo bem?\n\n# vazio\n# Pix\n#sem espaço é texto\n");
        assert_eq!(
            found,
            [("Oi".into(), "Olá,\n\ntudo bem?".into()), ("Pix".into(), "#sem espaço é texto".into())] as [(String, String); 2]
        );
        assert_eq!(parse_snippets(SNIPPETS_HELP).len(), 1);
    }

    #[test]
    fn busca_por_palavras_sem_acento() {
        let hay = fold("Colar sem formatação");
        assert_eq!(rank(&hay, "colar"), Some(0));
        assert_eq!(rank(&hay, "formatacao"), Some(1));
        assert_eq!(rank(&hay, "acao colar"), Some(2));
        assert_eq!(rank(&hay, "calculadora"), None);
        assert_eq!(rank(&hay, ""), Some(0));
    }
}
