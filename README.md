<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="brand/logos/lockup-dark.svg">
    <img src="brand/logos/lockup-light.svg" alt="vupt." width="310">
  </picture>
</p>

<p align="center">Um canivete suíço para o macOS: clipboard, janelas, armazenamento e memória num painel só.</p>

---

O Vupt fica na barra de menus e abre um painel no estilo da Central de Controle: guarda o que você copia, troca de janela no <kbd>⌥</kbd> <kbd>Tab</kbd>, mostra o que ocupa o disco e a memória e desinstala apps com os restos. É escrito em Rust sobre o AppKit, sem Electron e sem runtime.

## O que faz

| | Atalho | |
|---|---|---|
| **Clipboard** | <kbd>⌘</kbd> <kbd>⇧</kbd> <kbd>V</kbd> | Abre o histórico com busca. <kbd>↩</kbd> ou um clique cola, <kbd>⌘</kbd> <kbd>1</kbd>–<kbd>9</kbd> cola direto, <kbd>⌘</kbd> <kbd>⌫</kbd> apaga o item. |
| **Janelas** | <kbd>⌥</kbd> <kbd>Tab</kbd> | Alterna entre janelas (não só entre apps), na ordem de uso. <kbd>⌥</kbd> <kbd>⇧</kbd> <kbd>Tab</kbd> volta. |

| **Armazenamento** | | Caches, maiores arquivos e desinstalador (o app e os restos em `~/Library`). Lista com tamanhos antes; só vai para a Lixeira o que você marcar. |
| **Memória** | | Uso da RAM e os maiores processos, com um Encerrar que pede ao app para fechar. |
| **Ajustes** | | Abrir no login, pausar o clipboard, permissão de Acessibilidade. |

Clicar no ícone da barra de menus abre o painel; o clique direito abre o menu. Aberto por você, o Vupt aparece no Dock; <kbd>⌘</kbd> <kbd>Q</kbd> tira do Dock e ele continua na barra de menus (<kbd>⌥</kbd> <kbd>⌘</kbd> <kbd>Q</kbd> encerra de verdade).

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
- Nada é apagado sozinho: a limpeza lista antes e manda para a Lixeira, só dentro da sua pasta de usuário.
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

Editar os atalhos pelo painel, gerenciar os itens de login de outros apps, fixar itens do clipboard e baixar o uso de memória. O plano original está em [SPEC.md](SPEC.md).
