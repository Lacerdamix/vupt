//! Leitura de memória e processos, só enquanto a janela principal está aberta.
//! ponytail: usa `vm_stat` e `ps` do sistema em vez de declarar as chamadas Mach à mão;
//! trocar por host_statistics64/proc_pidinfo se os ~15 ms por leitura incomodarem.

use std::process::Command;

/// Bytes.
#[derive(Debug, PartialEq)]
pub struct Mem {
    pub app: u64,
    pub wired: u64,
    pub compressed: u64,
}

impl Mem {
    pub fn used(&self) -> u64 {
        self.app + self.wired + self.compressed
    }
}

#[derive(Debug, PartialEq)]
pub struct Proc {
    pub name: String,
    pub rss: u64,
    pub cpu: String,
}

fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).output().ok()?;
    String::from_utf8(out.stdout).ok()
}

/// Mesma conta do Monitor de Atividade: memória de apps + residente + comprimida.
pub fn parse_vm_stat(out: &str) -> Option<Mem> {
    let page: u64 = out.split("page size of ").nth(1)?.split(' ').next()?.parse().ok()?;
    let pages = |key: &str| -> Option<u64> {
        let line = out.lines().find(|l| l.starts_with(key))?;
        line.rsplit(' ').next()?.trim_end_matches('.').parse().ok()
    };
    Some(Mem {
        app: pages("Anonymous pages")?.saturating_sub(pages("Pages purgeable")?) * page,
        wired: pages("Pages wired down")? * page,
        compressed: pages("Pages occupied by compressor")? * page,
    })
}

/// Linhas de `ps -Aceo pid=,rss=,pcpu=,comm= -m`: já vêm ordenadas por memória.
pub fn parse_ps(out: &str, max: usize) -> Vec<Proc> {
    out.lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let (_pid, rss, cpu) = (parts.next()?, parts.next()?, parts.next()?);
            let name = parts.collect::<Vec<_>>().join(" ");
            Some(Proc { name, rss: rss.parse::<u64>().ok()? * 1024, cpu: cpu.to_string() })
        })
        .take(max)
        .collect()
}

pub fn memory() -> Option<Mem> {
    parse_vm_stat(&run("/usr/bin/vm_stat", &[])?)
}

/// ponytail: mostra o RSS, que não bate exatamente com a coluna "Memória" do Monitor de Atividade.
pub fn top_processes(max: usize) -> Vec<Proc> {
    run("/bin/ps", &["-Aceo", "pid=,rss=,pcpu=,comm=", "-m"])
        .map(|out| parse_ps(&out, max))
        .unwrap_or_default()
}

/// "1,8 GB", "329 MB".
pub fn human(bytes: u64) -> String {
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB).replace('.', ",")
    } else {
        format!("{:.0} MB", b / (1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_vm_stat() {
        let out = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\n\
            Pages free:                                     4153.\n\
            Pages wired down:                                100.\n\
            Pages purgeable:                                  10.\n\
            Anonymous pages:                                 210.\n\
            Pages occupied by compressor:                     50.\n";
        let mem = parse_vm_stat(out).unwrap();
        assert_eq!(mem, Mem { app: 200 * 16384, wired: 100 * 16384, compressed: 50 * 16384 });
        assert_eq!(mem.used(), 350 * 16384);
        assert_eq!(parse_vm_stat("lixo"), None);
    }

    #[test]
    fn le_ps() {
        let out = "96482 329632   3.8 Claude Helper (Renderer)\n 2214 1024   0.0 zsh\nlinha ruim\n";
        let procs = parse_ps(out, 5);
        assert_eq!(procs.len(), 2);
        assert_eq!(procs[0].name, "Claude Helper (Renderer)");
        assert_eq!(procs[0].rss, 329632 * 1024);
        assert_eq!(procs[1].cpu, "0.0");
        assert_eq!(parse_ps(out, 1).len(), 1);
    }

    #[test]
    fn formata_tamanho() {
        assert_eq!(human(1932735283), "1,8 GB");
        assert_eq!(human(329 * 1024 * 1024), "329 MB");
    }
}
