//! Presentation only. Paths, untranslated action IDs and raw sort keys stay in the model.
use super::*;
use crate::local_time::{CivilDate, LocalTimeZone};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) struct Locale {
    pub pt: bool,
    decimal_comma: bool,
    day_first: bool,
    zone: LocalTimeZone,
}

fn portuguese(category: &str) -> bool {
    ["LC_ALL", category, "LANG"]
        .into_iter()
        .find_map(|k| std::env::var(k).ok().filter(|s| !s.is_empty()))
        .is_some_and(|s| s.split(['_', '-', '.']).next() == Some("pt"))
}
impl Locale {
    pub fn current() -> Self {
        Self {
            pt: portuguese("LC_MESSAGES"),
            decimal_comma: portuguese("LC_NUMERIC"),
            day_first: portuguese("LC_TIME"),
            zone: LocalTimeZone::local(),
        }
    }
    pub fn tr<'a>(&self, s: &'a str) -> &'a str {
        if self.pt { pt_br(s) } else { s }
    }
    pub fn caption(&self, text: &str) -> String {
        if !self.pt {
            return text.into();
        }
        if let Some(path) = text.strip_suffix(" — Unsupported special file") {
            return format!("{path} — {}", self.tr("Unsupported special file"));
        }
        let (body, locked) = text
            .strip_suffix(" · Locked")
            .map_or((text, ""), |v| (v, " · Bloqueado"));
        let (prefix, body) = ["✓ ", "□ ", "› "]
            .into_iter()
            .find_map(|p| body.strip_prefix(p).map(|s| (p, s)))
            .unwrap_or(("", body));
        let (word, suffix) = body
            .split_once("  ")
            .map_or((body, ""), |(word, _)| (word, &body[word.len()..]));
        let (word, ellipsis) = word.strip_suffix('…').map_or((word, ""), |s| (s, "…"));
        format!("{prefix}{}{ellipsis}{suffix}{locked}", self.tr(word))
    }
    pub fn count(&self, n: usize, one: &str, many: &str) -> String {
        format!("{n} {}", self.tr(if n == 1 { one } else { many }))
    }
    /// Names one item and counts several.
    fn subject(&self, names: &[String]) -> String {
        match names {
            [name] => format!("“{name}”"),
            _ => self.count(names.len(), "item", "items"),
        }
    }
    pub fn trash_question(&self, names: &[String]) -> String {
        let subject = self.subject(names);
        if self.pt {
            format!("Mover {subject} para a lixeira?")
        } else {
            format!("Move {subject} to Trash?")
        }
    }
    pub fn delete_question(&self, names: &[String]) -> String {
        let subject = self.subject(names);
        if self.pt {
            format!("Excluir {subject} permanentemente? Esta ação não pode ser desfeita.")
        } else {
            format!("Permanently delete {subject}? This cannot be undone.")
        }
    }
    pub fn icon_question(&self, names: &[String]) -> String {
        let subject = self.subject(names);
        if self.pt {
            format!("Excluir {subject} da área de trabalho? O conteúdo é mantido.")
        } else {
            format!("Delete {subject} from the desktop? The contents are kept.")
        }
    }
    pub fn selected(&self, n: usize) -> String {
        self.count(
            n,
            "selected",
            if self.pt {
                "selected items"
            } else {
                "selected"
            },
        )
    }
    fn exact(&self, n: u128) -> String {
        let s = n.to_string();
        let mut text = String::new();
        for (i, ch) in s.chars().enumerate() {
            if i > 0 && (s.len() - i) % 3 == 0 {
                text.push(if self.decimal_comma { '.' } else { ',' })
            }
            text.push(ch);
        }
        format!("{text} {}", if n == 1 { "byte" } else { "bytes" })
    }
    pub fn size(&self, n: u128, binary: bool, full: bool) -> String {
        let units = if binary {
            ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"]
        } else {
            ["B", "kB", "MB", "GB", "TB", "PB", "EB"]
        };
        let step = if binary { 1024. } else { 1000. };
        let mut x = n as f64;
        let mut i = 0;
        while x >= step && i < units.len() - 1 {
            x /= step;
            i += 1;
        }
        if i == 0 {
            return if full {
                self.exact(n)
            } else {
                format!("{n} B")
            };
        }
        let mut value = format!("{x:.1}");
        if self.decimal_comma {
            value = value.replace('.', ",");
        }
        let mut result = format!("{value} {}", units[i]);
        if full {
            result.push_str(&format!(" ({})", self.exact(n)))
        }
        result
    }
    pub fn date(&self, t: SystemTime) -> String {
        let seconds = match t.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_secs() as i64,
            Err(e) => {
                -(e.duration().as_secs() as i64) - i64::from(e.duration().subsec_nanos() != 0)
            }
        };
        let local = seconds.saturating_add(self.zone.offset_at(seconds) as i64);
        let CivilDate { year, month, day } =
            CivilDate::from_days_since_epoch(local.div_euclid(86400));
        let hour = local.rem_euclid(86400) / 3600;
        let minute = local.rem_euclid(3600) / 60;
        if self.day_first {
            format!("{day:02}/{month:02}/{year:04} {hour:02}:{minute:02}")
        } else {
            format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
        }
    }
    pub fn field(&self, field: Field, e: &hexface_thunar::Entry, binary: bool) -> String {
        match field {
            Field::Name => field.value(e),
            Field::Kind => self.tr(&field.value(e)).into(),
            Field::Size => e
                .size
                .map(|n| self.size(n.into(), binary, false))
                .unwrap_or_else(|| "—".into()),
            Field::Modified => e
                .modified
                .map(|t| self.date(t))
                .unwrap_or_else(|| "—".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formats_preserve_units_plural_and_local_day() {
        let pt = Locale {
            pt: true,
            decimal_comma: true,
            day_first: true,
            zone: LocalTimeZone::from_identifier(Some("America/Sao_Paulo")),
        };
        assert_eq!(pt.date(UNIX_EPOCH), "31/12/1969 21:00");
        assert_eq!(pt.count(0, "file", "files"), "0 arquivos");
        assert_eq!(pt.count(1, "file", "files"), "1 arquivo");
        assert_eq!(pt.size(1536, true, true), "1,5 KiB (1.536 bytes)");
        assert_eq!(pt.size(1500, false, false), "1,5 kB");
        assert_eq!(pt.caption("✓ New tab    Ctrl+T"), "✓ Nova aba    Ctrl+T");
        assert_eq!(pt.caption("Untranslated"), "Untranslated");
        let en = Locale {
            pt: false,
            decimal_comma: false,
            day_first: false,
            zone: LocalTimeZone::utc(),
        };
        assert_eq!(en.size(1536, true, true), "1.5 KiB (1,536 bytes)");
        assert_eq!(en.date(UNIX_EPOCH), "1970-01-01 00:00");
        assert_eq!(en.size(1, true, true), "1 byte");
    }
}

fn pt_br(s: &str) -> &str {
    match s {
        "File" => "Arquivo",
        "Unsupported special file" => "Arquivo não compatível.",
        "Edit" => "Editar",
        "View" => "Ver",
        "Go" => "Ir",
        "Bookmarks" => "Favoritos",
        "Help" => "Ajuda",
        "Minimize" => "Minimizar",
        "Maximize" => "Maximizar",
        "Restore" => "Restaurar",
        "Close" => "Fechar",
        "Back" => "Voltar",
        "Forward" => "Avançar",
        "Up" => "Acima",
        "Home" => "Pasta pessoal",
        "Location" => "Localização",
        "Search" => "Pesquisar",
        "Open location" => "Abrir localização",
        "Move earlier ·" => "Mover para antes ·",
        "Move later ·" => "Mover para depois ·",
        "Show or hide ·" => "Mostrar ou ocultar ·",
        "Search in this folder" => "Pesquisar nesta pasta",
        "Close search" => "Fechar pesquisa",
        "Reload" => "Recarregar",
        "Parent" => "Pasta superior",
        "New tab" => "Nova aba",
        "New window" => "Nova janela",
        "Close tab" => "Fechar aba",
        "Duplicate tab" => "Duplicar aba",
        "Move tab to new window" => "Mover aba para nova janela",
        "Move to new window" => "Mover para nova janela",
        "Move to other pane" => "Mover para o outro painel",
        "Open in new tab" => "Abrir em nova aba",
        "Open in new window" => "Abrir em nova janela",
        "Copy path" => "Copiar caminho",
        "New folder" => "Nova pasta",
        "New file" => "Novo arquivo",
        "Open" => "Abrir",
        "Open with" => "Abrir com",
        "Open With" => "Abrir com",
        "Open selected" => "Abrir seleção",
        "Properties" => "Propriedades",
        "Move to Trash" => "Mover para a lixeira",
        "Browse Trash" => "Abrir lixeira",
        "Browse Trash ●" => "Abrir lixeira ●",
        "Trash" => "Lixeira",
        "Empty Trash" => "Esvaziar lixeira",
        "Copy" => "Copiar",
        "Cut" => "Recortar",
        "Paste" => "Colar",
        "Paste into folder" => "Colar na pasta",
        "Undo" => "Desfazer",
        "Redo" => "Refazer",
        "Rename" => "Renomear",
        "Bulk rename" => "Renomear em massa",
        "Create link" => "Criar link",
        "Create" => "Criar",
        "Create New Folder" => "Criar nova pasta",
        "Create Empty File" => "Criar arquivo vazio",
        "Create Document from Template" => "Criar documento a partir de modelo",
        "New Folder" => "Nova pasta",
        "New Empty File" => "Novo arquivo vazio",
        "Copy into" => "Copiar para",
        "Move into" => "Mover para",
        "Use as template" => "Usar como modelo",
        "Delete permanently" => "Excluir permanentemente",
        "The item was not created" => "O item não foi criado",
        "Some items were not removed" => "Alguns itens não foram removidos",
        "More actions" => "Mais ações",
        "Devices" => "Dispositivos",
        "Media settings" => "Configurações de mídia",
        "Preferences" => "Preferências",
        "All file actions" => "Todas as ações de arquivo",
        "Select all" => "Selecionar tudo",
        "Select by pattern" => "Selecionar por padrão",
        "Invert selection" => "Inverter seleção",
        "File views" => "Modos de exibição",
        "Edit toolbar" => "Editar barra de ferramentas",
        "Breadcrumb location bar" => "Barra de localização com botões",
        "Always show tabs" => "Sempre mostrar abas",
        "Status bar" => "Barra de status",
        "Split view" => "Visão dividida",
        "Toggle sidebar" => "Mostrar ou ocultar painel lateral",
        "Sidebar" => "Painel lateral",
        "Shortcuts" => "Atalhos",
        "Tree" => "Árvore",
        "Show hidden files" => "Mostrar arquivos ocultos",
        "Zoom in" => "Ampliar",
        "Zoom out" => "Reduzir",
        "Normal size" => "Tamanho normal",
        "Folders first" => "Pastas primeiro",
        "Multiple selection" => "Seleção múltipla",
        "Configure columns" => "Configurar colunas",
        "Preview pane" => "Painel de visualização",
        "Preview" => "Visualização",
        "Open with one click" => "Abrir com um clique",
        "Open with double-click" => "Abrir com clique duplo",
        "Single-click folders only" => "Um clique apenas em pastas",
        "Select on hover" => "Selecionar ao passar o ponteiro",
        "Add bookmark" => "Adicionar favorito",
        "About Hexface Thunar" => "Sobre o Hexface Thunar",
        "Icons" => "Ícones",
        "Icon view" => "Visão em ícones",
        "Detailed list" => "Lista detalhada",
        "Compact view" => "Visão compacta",
        "Compact list" => "Lista compacta",
        "Last used view" => "Última visualização usada",
        "Default for new folders" => "Padrão para novas pastas",
        "Selection totals" => "Totais da seleção",
        "Free space" => "Espaço livre",
        "File type" => "Tipo de arquivo",
        "Hidden count" => "Contagem de ocultos",
        "Restore defaults" => "Restaurar padrões",
        "Display" => "Exibição",
        "Side pane" => "Painel lateral",
        "Behavior" => "Comportamento",
        "Advanced" => "Avançado",
        "Compact toolbar" => "Barra de ferramentas compacta",
        "Thumbnail previews" => "Miniaturas",
        "Image preview pane" => "Painel de visualização de imagens",
        "Use binary file sizes" => "Usar unidades binárias",
        "Reset display" => "Redefinir exibição",
        "Reset toolbar" => "Redefinir barra de ferramentas",
        "Reset navigation" => "Redefinir navegação",
        "Reset behavior" => "Redefinir comportamento",
        "Reset shortcuts" => "Redefinir atalhos",
        "Hidden" => "Oculto",
        "Places and devices" => "Locais e dispositivos",
        "Folder tree" => "Árvore de pastas",
        "Middle-click opens folders in tabs" => "Abrir pastas em abas com o botão do meio",
        "Middle-click closes tabs" => "Fechar abas com o botão do meio",
        "Switch to newly opened folders" => "Alternar para as novas abas",
        "Removable media and volume actions" => "Ações para volumes e mídias removíveis",
        "Devices and network locations" => "Dispositivos e locais de rede",
        "Swap shortcuts" => "Trocar atalhos",
        "Keep current" => "Manter atual",
        "Preferences saved" => "Preferências salvas",
        "Name" => "Nome",
        "Size" => "Tamanho",
        "Type" => "Tipo",
        "Modified" => "Modificado",
        "Accessed" => "Acessado",
        "Created" => "Criado",
        "Folder" => "Pasta",
        "Link" => "Link",
        "Folder link" => "Link para pasta",
        "folder" => "pasta",
        "folders" => "pastas",
        "file" => "arquivo",
        "files" => "arquivos",
        "item" => "item",
        "items" => "itens",
        "selected" => "selecionado",
        "selected items" => "selecionados",
        "unreadable" => "ilegíveis",
        "Reading folder…" => "Lendo pasta…",
        "Searching" => "Pesquisando",
        "Results for" => "Resultados para",
        "General" => "Geral",
        "Permissions" => "Permissões",
        "Providers" => "Provedores",
        "Owner" => "Proprietário",
        "Group" => "Grupo",
        "Others" => "Outros",
        "Read" => "Leitura",
        "Write" => "Gravação",
        "Execute" => "Executar",
        "Edit mode" => "Editar modo",
        "Set group" => "Definir grupo",
        "Include contents" => "Incluir conteúdo",
        "Apply changes" => "Aplicar alterações",
        "No additional properties for this selection" => {
            "Nenhuma propriedade adicional para esta seleção"
        }
        "Open in editor" => "Abrir no editor",
        "Reading selection" => "Lendo seleção",
        "Command" => "Comando",
        "Save as default on launch" => "Salvar como padrão ao iniciar",
        "Recommended" => "Recomendados",
        "Other applications" => "Outros aplicativos",
        "Cancel" => "Cancelar",
        "Next" => "Próximo",
        "Previous" => "Anterior",
        "Remove" => "Remover",
        "Done" => "Concluído",
        "Visible" => "Visível",
        "Move up" => "Mover para cima",
        "Move down" => "Mover para baixo",
        "Move →" => "Mover →",
        "Transfers" => "Transferências",
        "Working" => "Processando",
        "Close window" => "Fechar janela",
        "Connect to server" => "Conectar ao servidor",
        "Network actions" => "Ações de rede",
        "Return to the previous folder" => "Voltar à pasta anterior",
        "Go to the next folder in history" => "Avançar para a próxima pasta no histórico",
        "Open the parent folder" => "Abrir a pasta superior",
        "Show or hide files whose names begin with a dot" => {
            "Mostrar ou ocultar arquivos cujo nome começa com um ponto"
        }
        "Choose how to display files in this folder" => {
            "Escolher como exibir os arquivos desta pasta"
        }
        "Choose which details appear in the status bar" => {
            "Escolher os detalhes da barra de status"
        }
        "Choose and arrange the toolbar buttons" => {
            "Escolher e organizar os botões da barra de ferramentas"
        }
        "Keep the tab strip visible for a single folder" => {
            "Mostrar a barra de abas com uma única pasta"
        }
        "Switch between an editable path and folder buttons" => {
            "Alternar entre caminho editável e botões de pasta"
        }
        "Display files as a grid of icons" => "Exibir arquivos em uma grade de ícones",
        "Display files in compact columns" => "Exibir arquivos em colunas compactas",
        "Display a list with file details" => "Exibir uma lista com detalhes dos arquivos",
        "Increase the size of file icons" => "Aumentar os ícones dos arquivos",
        "Decrease the size of file icons" => "Reduzir os ícones dos arquivos",
        "Show or hide a preview of the selected file" => {
            "Mostrar ou ocultar a prévia do arquivo selecionado"
        }
        "Choose and arrange the columns in the detailed list" => {
            "Escolher e organizar as colunas na lista detalhada"
        }
        "Open the current folder in a new tab" => "Abrir a pasta atual em uma nova aba",
        "Open the current folder in a new window" => "Abrir a pasta atual em uma nova janela",
        "Show or hide a second file pane" => "Mostrar ou ocultar o segundo painel",
        "Confirm execution" => "Confirmar execução",
        "View text" => "Ver texto",
        "Run launcher" => "Executar lançador",
        "Run program" => "Executar programa",
        "Skip" => "Ignorar",
        "Untrusted file. Run only if you trust its source." => {
            "Arquivo não confiável. Execute apenas se confiar na origem."
        }
        "Marked trusted. Confirm before running." => {
            "Marcado como confiável. Confirme antes de executar."
        }
        "Replace" => "Substituir",
        "Keep both" => "Manter ambos",
        "Retry" => "Tentar novamente",
        "Delete" => "Excluir",
        "Save" => "Salvar",
        "Apply" => "Aplicar",
        "Move" => "Mover",
        "Path" => "Caminho",
        "Pattern" => "Padrão",
        "Name conflict" => "Conflito de nomes",
        "Details" => "Detalhes",
        "Hide" => "Ocultar",
        "No transfers" => "Nenhuma transferência",
        "Pause" => "Pausar",
        "Resume" => "Continuar",
        "Conflict" => "Conflito",
        "Cancel search" => "Cancelar pesquisa",
        "Back to folder" => "Voltar à pasta",
        "Computer" => "Computador",
        "Places" => "Locais",
        "Network" => "Rede",
        "File system" => "Sistema de arquivos",
        "Browse Network" => "Navegar na rede",
        "Recent" => "Recentes",
        "Desktop" => "Área de trabalho",
        "Documents" => "Documentos",
        "Pictures" => "Imagens",
        "Music" => "Músicas",
        "Videos" => "Vídeos",
        "Arrange items" => "Organizar itens",
        "Ascending" => "Crescente",
        "Descending" => "Decrescente",
        "Clear saved folder view" => "Limpar visualização salva da pasta",
        "Clear selection" => "Limpar seleção",
        "Close all windows" => "Fechar todas as janelas",
        "Desktop (Create link)" => "Área de trabalho (criar link)",
        "Duplicate" => "Duplicar",
        "Empty file" => "Arquivo vazio",
        "Folder buttons" => "Botões de pastas",
        "Text entry" => "Campo de texto",
        "Location selector" => "Seletor de local",
        "Move left" => "Mover para a esquerda",
        "Move right" => "Mover para a direita",
        "New document" => "Novo documento",
        "Remove bookmark" => "Remover favorito",
        "Rename bookmark" => "Renomear favorito",
        "Hide shortcut" => "Ocultar atalho",
        "Send to" => "Enviar para",
        "Show side pane" => "Mostrar painel lateral",
        "Side pane (Add bookmark)" => "Painel lateral (adicionar favorito)",
        "Templates" => "Modelos",
        "Mount and open" => "Montar e abrir",
        "Open folder" => "Abrir pasta",
        "Unmount" => "Desmontar",
        "Eject" => "Ejetar",
        "Safely remove" => "Remover com segurança",
        "Power off" => "Desligar",
        "The file manager of the Hexface desktop" => "O gerenciador de arquivos do ambiente Hexface",
        "Based on Thunar 4.20.7 from the Xfce project" => "Baseado no Thunar 4.20.7 do projeto Xfce",
        _ => s,
    }
}
