<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="brand/logos/lockup-dark.svg">
    <img src="brand/logos/lockup-light.svg" alt="vupt." width="310">
  </picture>
</p>

<p align="center">Histórico de clipboard e alternador de janelas para macOS, num app só e leve.</p>

---

O Vupt fica na barra de menus e faz o trabalho de dois apps: guarda o que você copia e troca de janela no <kbd>⌥</kbd> <kbd>Tab</kbd>. É escrito em Rust sobre o AppKit, sem Electron e sem runtime: o `.app` tem cerca de 2 MB e usa perto de 16 MB de memória parado.

## O que faz

| | Atalho | |
|---|---|---|
| **Clipboard** | <kbd>⌘</kbd> <kbd>⇧</kbd> <kbd>V</kbd> | Abre o histórico com busca; <kbd>↩</kbd> cola o item escolhido. |
| **Janelas** | <kbd>⌥</kbd> <kbd>Tab</kbd> | Alterna entre janelas (não só entre apps), na ordem de uso. <kbd>⌥</kbd> <kbd>⇧</kbd> <kbd>Tab</kbd> volta. |

Com o alternador aberto: <kbd>←</kbd> <kbd>→</kbd> movem, <kbd>Esc</kbd> cancela, <kbd>M</kbd> minimiza, <kbd>W</kbd> fecha a janela e <kbd>Q</kbd> encerra o app.

## Instalar

Precisa do [Rust](https://rustup.rs) e, para o ícone completo, do Xcode.

```bash
./bundle.sh --install
```

Isso compila, monta e assina o `Vupt.app` e o copia para `/Applications`. Na primeira vez, libere o Vupt em **Ajustes do Sistema › Privacidade e Segurança › Acessibilidade**: sem isso os atalhos não funcionam.

## Configurar

O arquivo `~/.config/vupt/config.toml` é criado na primeira execução. Dá para trocar os atalhos, o tamanho do histórico, os apps ignorados e ligar o `launch_at_login`. Reabra o app depois de editar.

Se o arquivo tiver um erro, o Vupt desliga o clipboard e avisa no menu, em vez de adivinhar o que você quis dizer.

## Privacidade

- O histórico fica só no seu Mac, em `~/Library/Application Support/vupt/`, legível apenas pelo seu usuário.
- Senhas não entram: o Vupt ignora o que os gerenciadores de senha marcam como secreto e tudo o que vem dos apps em `ignore_apps`.
- Nada sai para a rede.

## Marca

O kit completo está em [`brand/`](brand/), com o [manual](brand/Manual-de-marca-vupt.pdf), logos, ícones e tokens.

| Cor | Hex |
|---|---|
| Volt | `#C8FA75` |
| Carbon | `#111113` |
| Graphite | `#242428` |
| Cloud | `#F5F5F3` |
| Muted | `#A1A1AA` |

## Próximos passos

Faxina (limpeza de caches, desinstalador completo e itens de login), sempre listando antes e mandando para a Lixeira. O plano inteiro está em [SPEC.md](SPEC.md).
