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

## F2

Form, Dialog, PasswordInput, Progress/RunTimer e DocumentTabs.

### Dialog / ConfirmDialog

- **Sem animação de saída.** O diálogo só anima ao abrir; como o app decide `open` por
  `Option`/estado, fechar zera o estado e o conteúdo some no mesmo quadro. Para ter o
  fade de saída, o app precisaria guardar o último conteúdo; não fizemos.
- **Dialog com estado em `Option`.** Lentes (`|shell| &mut ...`) não podem falhar, então
  os estados dos formulários (`ConnectionDialog`, `VaultDialog`, `TaskUi`) ficam sempre
  presentes e `open` diz se aparecem; o `PasswordPrompt` usa um `get_or_insert_with` só para
  a lente compilar. Uma lente `Fn(&mut V) -> Option<&mut S>` ou um `Dialog::form(state)`
  tiraria esse contorno.
- **Rodapé de dois lados.** `.cancel(..).primary(..)` só cobre dois botões; "Testar" à
  esquerda e "Salvar / Salvar e conectar" à direita pedem `.footer(..)` e o `busy` não
  desabilita esses botões (desabilitamos o Testar à mão).

### Form / Field

- **Campos lado a lado** (Host | Porta, Banco | Usuário, como no egui) não existem:
  `Form` empilha. Usar `Field::render` numa linha própria perde o `focus_first_invalid`,
  então ficou empilhado. Um `Form::row(vec![Field..])` resolveria.
- **Mensagem de validação do core é texto livre.** `ConnectionProfile::validate` devolve
  `String`; o mapeamento para o campo é por prefixo da mensagem (`Spot`). Um erro tipado
  no core seria melhor (não é do crate, mas pesou aqui).
- `NumberInput` pede `range(1, 65535)`, mas para driver de arquivo a porta é 0; o campo
  fica escondido nesse caso e o valor é forçado a 0 em `finish`.

### PasswordInput

- **`.saved(true)` não tem "esquecer" de verdade no app**: `on_forget` só serve se o app
  apagar a senha do chaveiro; o egui também só troca ao digitar, então não ligamos.
- **Tremida só por `PasswordState::shake(cx)`**, que exige `EventCx`; o erro do cofre
  chega num clique/Enter, então funciona, mas uma falha vinda de evento assíncrono não
  teria `EventCx` à mão.
- O texto lido é `&str` do buffer secreto; o `Secret` do core copia para `String` normal
  (inevitável hoje).

### Combobox / SegmentedControl / FileField

- **`FileField` só tem "Procurar…" de arquivo.** A pasta do backup e o "Novo arquivo…" do
  SQLite usam `rfd` direto no `on_browse` (síncrono, trava a UI enquanto o seletor está
  aberto). Um `on_browse` assíncrono ou `FileField::folder()` evitaria.
- **`Combobox` sem item "(raiz)" fixo.** A pasta da conexão usa um item de valor 0 e o
  índice das pastas somado de 1; o estado guarda `usize`, não um valor tipado.
- **`SegmentedControl` por índice**, não por valor: o app mapeia índice para driver/SSL.
- **Cor da conexão**: não há seletor de cor/swatch; foram `div`s clicáveis.

### Progress / RunTimer

- **Progresso determinado de backup/restore** não existe no backend (só linhas de log); o
  painel usa `Progress::indeterminate`. O egui media o tamanho do arquivo de tempos em
  tempos; não portamos.
- `RunTimer` mostra `mm:ss.d` e não tem formato configurável; o painel usa o dele.

### DocumentTabs

- **Estado e dados em dois lugares.** `DocTabsState.order/active` é a verdade da ordem; o
  `Vec<Tab>` do app é reordenado a cada render (`resync_tabs`) pela ordem do estado. Um
  `DocumentTabs` genérico sobre os itens (o app entrega `Vec<T>` e `on_reorder(from, to)`)
  evitaria a sincronização.
- **Nova aba abre depois da ativa** (convenção do `DocTabsState::open`), não no fim como
  antes.
- **`on_close` roda antes do estado fechar**, e o app remove a aba (cancelando a consulta)
  ali; ao fechar a última, o app abre outra dentro do próprio `on_close`.
- Sem "não salva": o editor SQL não tem esse conceito; só `loading` (consulta rodando).
- Atalhos (`bind_keys`: Ctrl+Tab, Cmd+W, Cmd+1..9) não foram ligados.
