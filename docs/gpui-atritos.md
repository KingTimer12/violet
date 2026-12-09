# Atritos com a API do higanbana-gpui

Pontos em que a API do crate não cobriu o que a UI egui faz, e como o Violet contornou.
O crate é só leitura aqui; cada item é candidato a pedido no higanbana-client.

## Splitter

- **Sem callback de fim de arraste.** `on_resize` dispara a cada movimento, então gravar as
  larguras ali escreveria o arquivo de configurações a cada pixel. Contorno: o `Shell` marca
  `layout_dirty` no `on_resize` e grava em `render` quando `SplitterState::dragging()` volta
  a `None`. Um `on_resize_end` (ou `on_drag_end`) tiraria esse polling do render.
- **Tamanho inicial só por `PanelSize` no `.panel(...)`.** Para restaurar a largura salva, o
  `Shell` relê `Settings` a cada render e passa `PanelSize::Px`/`Fraction`; só vale na
  primeira vez, porque depois o `SplitterState` manda. Um `SplitterState::with_sizes` já
  existe, mas exige montar o estado antes do primeiro render. Funciona, só não é óbvio.
- `on_resize` entrega pixels, não frações: a fração dos resultados é recalculada
  (`sizes[1] / soma`).

## TreeView

- **Clique simples só seleciona.** Expandir é pelo chevron, duplo clique ou setas; no egui um
  clique já alterna. Uma opção `.toggle_on_click(true)` aproximaria o comportamento.
- **Sem texto secundário na linha.** O egui mostrava o banco da conexão ao lado do nome
  (`conexão  banco`); o `TreeView` só aceita o rótulo (e o ponto de status). Hoje o nome do
  banco não aparece. Um `.detail(|id| Option<Cow<str>>)` resolveria.
- **Conexão offline precisa de `Children::Nodes(&[])`** para continuar expansível (e assim
  conectar ao expandir); `Children::Leaf` tiraria o chevron. Funciona, mas sem linha "Vazio".
- **`NodeId` é só `u64`.** O app faz hash da chave (`tree.rs`) e trata colisão por sondagem,
  por causa de funções sobrecarregadas (mesmo schema, nome e tipo).
- **Sem filtro de rótulo por callback**: o filtro (`set_filter`) não foi ligado ainda.

## ContextMenu

- **Menu dinâmico por alvo.** O `ContextMenu::target` abre no botão direito, mas os itens são
  fixos por instância. Como o menu da árvore depende do nó clicado, o `Shell` guarda o nó
  (`menu_node`), abre com `MenuState::open_at` pelo `on_context_menu` do `TreeView` e
  monta os itens a cada render. Funciona, mas um `ContextMenu::items_for(|ponto| ...)` ou
  um `MenuItem` com dados evitaria reconstruir a lista.
- **Atalho é só texto** (`.shortcut("cmd-c")` apenas desenha o `Kbd`; não registra nada).

## DataGrid

- **Ordenação é só um evento.** `on_sort` informa `(coluna, direção)` e o app precisa
  reordenar; o grid não aceita um vetor de permutação. O `ResultGrid` guarda `order` e
  traduz linha da tela para linha da origem em `cell`, `cell_text` e na cópia. Uma
  `.row_order(&[usize])` removeria o mapeamento manual.
- **A seleção é em coordenadas da tela.** Depois de ordenar, o `ResultGrid` limpa a seleção,
  porque `(linha, coluna)` passaria a apontar para outros dados.
- **Cópia é só pelo `on_copy`**: o app monta TSV e HTML por conta própria
  (`Selection::to_delimited` e `grid_html`). Servem bem, mas o par é repetido em todo app
  que copia; um `DataGrid::copy_with(|cell| ...)` padrão evitaria.
- **Cópia com cabeçalho** (item "Copy with headers" no menu de contexto) é do app; a tecla
  Cmd/Ctrl+C copia sem cabeçalho, como o egui.
- **Largura inicial** vem de `GridColumn::width`; o Violet manteve o cálculo por amostra de 100
  linhas e `CHAR_WIDTH` fixo em vez do auto-ajuste do crate (que só roda no duplo clique).
