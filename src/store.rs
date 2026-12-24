//! Histórico de clipboard: dedupe, limite e arquivo em disco. Sem AppKit, para ser testável.

use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;

/// ponytail: texto acima disto não entra, para o histórico não estourar a meta de RAM.
const MAX_ITEM_BYTES: usize = 1 << 20;

pub struct Store {
    /// Mais recente primeiro.
    pub items: Vec<String>,
    max: usize,
    path: PathBuf,
}

impl Store {
    /// Itens ficam separados por NUL, que não aparece em texto copiado.
    /// ponytail: arquivo reescrito inteiro a cada cópia; SQLite se o limite passar de milhares.
    pub fn load(path: PathBuf, max: usize) -> Self {
        let items = fs::read_to_string(&path)
            .map(|s| s.split('\0').filter(|i| !i.is_empty()).map(String::from).collect())
            .unwrap_or_default();
        let mut store = Store { items, max, path };
        store.items.truncate(max);
        store
    }

    /// Põe `text` no topo. Se já existia, sobe em vez de duplicar. `false` se foi ignorado.
    pub fn push(&mut self, text: &str) -> bool {
        if text.trim().is_empty() || text.len() > MAX_ITEM_BYTES {
            return false;
        }
        let text = text.replace('\0', "");
        self.items.retain(|i| *i != text);
        self.items.insert(0, text);
        self.items.truncate(self.max);
        self.save();
        true
    }

    /// Tira um item do histórico.
    pub fn remove(&mut self, index: usize) {
        if index < self.items.len() {
            self.items.remove(index);
            self.save();
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.save();
    }

    /// Índices dos itens que contêm `query`, sem diferenciar maiúsculas.
    pub fn search(&self, query: &str) -> Vec<usize> {
        let q = query.to_lowercase();
        (0..self.items.len())
            .filter(|&i| q.is_empty() || self.items[i].to_lowercase().contains(&q))
            .collect()
    }

    /// Grava num temporário e renomeia, para uma queda no meio não corromper o histórico.
    /// O arquivo é só do usuário (0600): o histórico pode ter dado sensível.
    fn save(&self) {
        let result = (|| -> std::io::Result<()> {
            if let Some(dir) = self.path.parent() {
                fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
            }
            let tmp = self.path.with_extension("tmp");
            let mut file =
                fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
            file.write_all(self.items.join("\0").as_bytes())?;
            fs::rename(&tmp, &self.path)
        })();
        if let Err(e) = result {
            eprintln!("vupt: não consegui gravar o histórico: {e}");
        }
    }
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
}
