//! Histórico de clipboard: dedupe, limite, fixados e arquivo em disco. Sem AppKit, para ser testável.

use std::borrow::Cow;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// ponytail: texto acima disto não entra, para o histórico não estourar a meta de RAM.
const MAX_ITEM_BYTES: usize = 1 << 20;
/// ponytail: imagem acima disto não entra, e só as 20 mais recentes ficam (as fixadas não
/// contam): no pior caso ~320 MB em disco. Orçamento em bytes se isso um dia apertar.
pub const MAX_IMAGE_BYTES: usize = 16 << 20;
/// Teto da imagem aberta na memória: um arquivo pequeno pode declarar um tamanho absurdo.
const MAX_DECODED_BYTES: u64 = 256 << 20;

/// Se a imagem cabe no teto depois de aberta, contando 4 canais de `depth` bits.
pub fn fits_decoded(width: u64, height: u64, depth: u64) -> bool {
    let bytes = width.checked_mul(height).and_then(|px| px.checked_mul(4)).and_then(|n| n.checked_mul(depth.max(8)));
    width > 0 && height > 0 && bytes.is_some_and(|bits| bits / 8 <= MAX_DECODED_BYTES)
}

/// Identidade de um item, para conferir se uma linha ainda aponta para ele.
pub fn id(item: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    item.hash(&mut hasher);
    hasher.finish()
}
const MAX_IMAGES: usize = 20;

// Caracteres de controle que abrem o que não é texto puro. Texto copiado nunca começa com
// eles (ver `text`), então quem copia não consegue forjar uma referência a arquivo.
/// No arquivo do histórico: o item está fixado.
const PIN: char = '\u{1d}';
/// IMAGE nome IMAGE descrição. O PNG fica em disco; na RAM, só isto.
const IMAGE: char = '\u{1e}';
/// FILES caminho FILES caminho…
const FILES: char = '\u{1f}';

pub enum Kind<'a> {
    Text(&'a str),
    /// Nome do PNG na pasta de imagens (ver `Store::image_path`).
    Image(&'a str),
    /// Caminhos de arquivos copiados no Finder. O arquivo em si não é guardado.
    Files(Vec<&'a str>),
}

pub fn kind(item: &str) -> Kind<'_> {
    if let Some(rest) = item.strip_prefix(IMAGE) {
        Kind::Image(rest.split(IMAGE).next().unwrap_or_default())
    } else if let Some(rest) = item.strip_prefix(FILES) {
        Kind::Files(rest.split(FILES).collect())
    } else {
        Kind::Text(item)
    }
}

/// Texto copiado, pronto para virar item: sem NUL (o separador do arquivo) e sem as marcas
/// reservadas no começo. O NUL sai antes: tirado depois, deixaria uma marca na frente.
pub fn text(copied: &str) -> String {
    copied.replace('\0', "").trim_start_matches([PIN, IMAGE, FILES]).to_string()
}

/// Item que aponta para os arquivos copiados.
pub fn files(paths: &[String]) -> String {
    paths.iter().filter(|path| !path.contains(FILES)).map(|path| format!("{FILES}{path}")).collect()
}

/// O que a lista mostra: o próprio texto, ou uma descrição da imagem ou dos arquivos.
pub fn label(item: &str) -> Cow<'_, str> {
    match kind(item) {
        Kind::Text(text) => Cow::Borrowed(text),
        Kind::Image(_) => Cow::Borrowed(item.rsplit(IMAGE).next().unwrap_or_default()),
        Kind::Files(paths) => {
            let names: Vec<&str> = paths.iter().map(|path| path.rsplit('/').next().unwrap_or(path)).collect();
            Cow::Owned(match names.len() {
                1 => format!("Arquivo: {}", names[0]),
                count => format!("{count} arquivos: {}", names.join(", ")),
            })
        }
    }
}

pub struct Store {
    /// Os `pinned` primeiros são os fixados; depois, do mais recente para o mais antigo.
    pub items: Vec<String>,
    pub pinned: usize,
    max: usize,
    path: PathBuf,
}

impl Store {
    /// Itens ficam separados por NUL, que não aparece em texto copiado.
    /// ponytail: arquivo reescrito inteiro a cada cópia; SQLite se o limite passar de milhares.
    pub fn load(path: PathBuf, max: usize) -> Self {
        let raw = fs::read_to_string(&path).unwrap_or_default();
        let (pins, rest): (Vec<&str>, Vec<&str>) =
            raw.split('\0').filter(|item| !item.is_empty()).partition(|item| item.starts_with(PIN));
        let pinned = pins.len();
        let mut items: Vec<String> = pins.iter().map(|item| &item[PIN.len_utf8()..]).chain(rest).map(String::from).collect();
        items.truncate(pinned + max);
        Store { items, pinned, max, path }
    }

    /// Põe o item no topo dos não fixados. Se já existia, sobe em vez de duplicar.
    /// `false` se foi ignorado (vazio, grande demais ou já fixado: fixado não sai do lugar).
    pub fn push(&mut self, item: &str) -> bool {
        if item.trim().is_empty() || item.len() > MAX_ITEM_BYTES {
            return false;
        }
        let item = item.replace('\0', "");
        let pinned = self.pinned;
        if self.items[..pinned].contains(&item) {
            return false;
        }
        self.items.retain(|i| *i != item);
        self.items.insert(pinned, item);
        self.items.truncate(pinned + self.max); // o limite vale para os soltos
        let (mut index, mut images) = (0, 0);
        self.items.retain(|i| {
            index += 1;
            index <= pinned || !i.starts_with(IMAGE) || {
                images += 1;
                images <= MAX_IMAGES
            }
        });
        self.save();
        true
    }

    /// Fixa o item, ou solta se já estava fixado. Fixado não cai pelo limite nem no "Limpar".
    pub fn toggle_pin(&mut self, index: usize) {
        if index >= self.items.len() {
            return;
        }
        let unpin = index < self.pinned;
        let item = self.items.remove(index);
        if unpin {
            self.pinned -= 1; // solto, volta como o mais recente
        }
        self.items.insert(self.pinned, item);
        if !unpin {
            self.pinned += 1;
        }
        self.items.truncate(self.pinned + self.max);
        self.save();
    }

    /// Tira um item do histórico, fixado ou não.
    pub fn remove(&mut self, index: usize) {
        if index < self.items.len() {
            self.items.remove(index);
            if index < self.pinned {
                self.pinned -= 1;
            }
            self.save();
        }
    }

    /// Apaga o histórico. Os fixados ficam: saem um a um, por `remove`.
    pub fn clear(&mut self) {
        self.items.truncate(self.pinned);
        self.save();
    }

    /// Índices dos itens que contêm `query`, sem diferenciar maiúsculas.
    pub fn search(&self, query: &str) -> Vec<usize> {
        let q = query.to_lowercase();
        (0..self.items.len())
            .filter(|&i| {
                // Imagem: busca na descrição, não no nome do arquivo. Arquivos: no caminho inteiro.
                let item = &self.items[i];
                let hay = if item.starts_with(IMAGE) { label(item) } else { Cow::Borrowed(item.as_str()) };
                q.is_empty() || hay.to_lowercase().contains(&q)
            })
            .collect()
    }

    /// Guarda o PNG na pasta de imagens e devolve o item que aponta para ele.
    /// ponytail: nome pelo hash de 64 bits do conteúdo; duas imagens colidirem é improvável
    /// em um histórico de centenas.
    pub fn save_image(&self, png: &[u8]) -> Option<String> {
        if png.len() > MAX_IMAGE_BYTES || png.len() < 25 || &png[12..16] != b"IHDR" || !png.starts_with(b"\x89PNG\r\n\x1a\n") {
            return None;
        }
        // Largura e altura estão sempre no mesmo lugar do cabeçalho (bloco IHDR).
        let size = |at: usize| u32::from_be_bytes([png[at], png[at + 1], png[at + 2], png[at + 3]]);
        if !fits_decoded(size(16).into(), size(20).into(), png[24].into()) {
            return None;
        }
        let mut hasher = DefaultHasher::new();
        png.hash(&mut hasher);
        let name = format!("{:016x}", hasher.finish());
        let path = self.image_path(&name)?;
        if !path.exists() {
            write_private(&path, png).ok()?;
        }
        Some(format!("{IMAGE}{name}{IMAGE}Imagem {}×{}", size(16), size(20)))
    }

    /// Onde está o PNG de um item de imagem. `None` se o nome não é um que o Vupt geraria:
    /// um histórico adulterado não faz o Vupt ler arquivo de outra pasta.
    pub fn image_path(&self, name: &str) -> Option<PathBuf> {
        (name.len() == 16 && name.bytes().all(|b| b.is_ascii_hexdigit())).then(|| self.images().join(format!("{name}.png")))
    }

    fn images(&self) -> PathBuf {
        self.path.with_extension("images")
    }

    /// Apaga os PNGs (e miniaturas) que nenhum item usa mais: sair do histórico é sair do disco.
    fn sweep(&self) {
        let Ok(entries) = fs::read_dir(self.images()) else { return };
        for entry in entries.flatten() {
            let file = entry.file_name();
            let name = file.to_str().and_then(|file| file.split('.').next()).unwrap_or_default();
            let used = self.items.iter().any(|item| matches!(kind(item), Kind::Image(n) if n == name));
            // Só mexe em arquivo com nome de imagem do Vupt.
            if !used && self.image_path(name).is_some() {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    fn save(&self) {
        let mut out = String::new();
        for (i, item) in self.items.iter().enumerate() {
            if i > 0 {
                out.push('\0');
            }
            if i < self.pinned {
                out.push(PIN);
            }
            out.push_str(item);
        }
        if let Err(e) = write_private(&self.path, out.as_bytes()) {
            eprintln!("vupt: não consegui gravar o histórico: {e}");
        }
        self.sweep();
    }
}

/// Grava num temporário e renomeia, para uma queda no meio não corromper o arquivo.
/// Pasta e arquivo são só do usuário (0700 e 0600): o histórico pode ter dado sensível.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    let tmp = path.with_extension("tmp");
    let mut file = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    file.write_all(bytes)?;
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedupe_limite_busca_e_disco() {
        let path = std::env::temp_dir().join(format!("vupt-test-{}/history", std::process::id()));
        let mut s = Store::load(path.clone(), 3);
        assert!(s.push("um"));
        assert!(s.push("dois\ncom linha"));
        assert!(s.push("um")); // sobe, não duplica
        assert_eq!(s.items, ["um", "dois\ncom linha"]);
        assert!(!s.push("  \n"));
        s.push("três");
        s.push("QUATRO"); // estoura o limite: o mais antigo cai
        assert_eq!(s.items, ["QUATRO", "três", "um"]);
        assert_eq!(s.search("quat"), [0]);
        assert_eq!(s.search("").len(), 3);
        s.remove(1);
        s.remove(9); // fora da lista: nada acontece
        assert_eq!(s.items, ["QUATRO", "um"]);
        s.push("três");
        s.push("QUATRO");

        assert_eq!(Store::load(path.clone(), 3).items, s.items); // sobrevive a reinício
        s.clear();
        assert!(Store::load(path.clone(), 3).items.is_empty());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn fixados_imagens_e_arquivos() {
        let path = std::env::temp_dir().join(format!("vupt-pins-{}/history", std::process::id()));
        let _ = fs::remove_dir_all(path.parent().unwrap());
        let mut s = Store::load(path.clone(), 2);
        s.push("a");
        s.push("b");
        s.toggle_pin(1);
        assert_eq!((s.items.clone(), s.pinned), (vec!["a".to_string(), "b".to_string()], 1));
        s.push("c");
        s.push("d"); // o limite de 2 é só dos soltos
        assert_eq!(s.items, ["a", "d", "c"]);
        assert!(!s.push("a")); // fixado não duplica nem sai do lugar
        assert_eq!(text("\u{1e}\u{1f}\u{1d}oi"), "oi"); // texto copiado não vira referência
        assert_eq!(text("\0\u{1f}\0\u{1d}/etc/passwd"), "/etc/passwd"); // nem escondendo a marca atrás de um NUL

        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend([0, 0, 4, 0, 0, 0, 3, 0, 8]); // 1024×768, 8 bits
        let mut bomb = png.clone();
        bomb[16..24].fill(0xff); // poucos bytes que abririam em exabytes
        assert!(s.save_image(&bomb).is_none());
        assert!(fits_decoded(6016, 3384, 16) && !fits_decoded(30_000, 30_000, 8) && !fits_decoded(0, 9, 8));
        let image = s.save_image(&png).unwrap();
        assert_eq!(label(&image), "Imagem 1024×768");
        let Kind::Image(name) = kind(&image) else { panic!("não é imagem") };
        let file = s.image_path(name).unwrap();
        let thumb = file.with_extension("thumb.png");
        fs::write(&thumb, "miniatura").unwrap();
        let alheio = file.with_file_name("foto-do-usuario.png");
        fs::write(&alheio, "não é do Vupt").unwrap();
        assert!(s.save_image(b"isto nao e um png, mas tem mais de 24 bytes").is_none());
        assert!(s.image_path("../../../etc/passwd").is_none());

        s.push(&image);
        assert!(s.search(name).is_empty() && s.search("1024") == [1]); // busca vê a descrição
        s.toggle_pin(1); // a imagem era o primeiro solto
        let again = Store::load(path.clone(), 2);
        assert_eq!((again.items, again.pinned), (s.items.clone(), 2)); // fixados sobrevivem a reinício
        s.clear();
        assert_eq!(s.items, ["a", image.as_str()]); // "Limpar" não leva os fixados
        assert!(file.exists() && thumb.exists());
        s.remove(1); // saiu do histórico, saiu do disco
        assert!(!file.exists() && !thumb.exists() && alheio.exists());
        assert_eq!(s.pinned, 1);
        s.toggle_pin(0);
        assert_eq!((s.items.clone(), s.pinned), (vec!["a".to_string()], 0));

        let item = files(&["/tmp/a b.pdf".to_string(), "/tmp/c.png".to_string()]);
        assert_eq!(label(&item), "2 arquivos: a b.pdf, c.png");
        assert!(matches!(kind(&item), Kind::Files(paths) if paths == ["/tmp/a b.pdf", "/tmp/c.png"]));
        assert_eq!(label(&files(&["/tmp/um.txt".to_string()])), "Arquivo: um.txt");
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
