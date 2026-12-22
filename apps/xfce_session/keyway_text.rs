//! Keyway's own texts in each of its languages, as its settings window and taskbar menu show
//! them on other desktops. Layout names come from the system's translations instead.
use std::{collections::HashMap, env, fs, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Language {
    English,
    Spanish,
    BrazilianPortuguese,
    Greek,
    EuropeanPortuguese,
}

impl Language {
    /// In the order the menu offers them, each under its own name.
    pub(super) const ALL: [(Self, &str); 5] = [
        (Self::English, "English"),
        (Self::Spanish, "Español"),
        (Self::BrazilianPortuguese, "Português (Brasil)"),
        (Self::Greek, "Ελληνικά"),
        (Self::EuropeanPortuguese, "Português (Portugal)"),
    ];
    /// The tag Keyway's configuration names it by.
    pub(super) fn tag(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::Spanish => "es",
            Self::BrazilianPortuguese => "pt-BR",
            Self::Greek => "el",
            Self::EuropeanPortuguese => "pt-PT",
        }
    }
    /// The chosen language, or else the desktop's; anything Keyway does not have gets English.
    pub(super) fn current(chosen: Option<&str>) -> Self {
        let tagged = |tag: &str| Self::ALL.iter().map(|(l, _)| *l).find(|l| l.tag() == tag);
        chosen.and_then(tagged).unwrap_or_else(|| {
            let locales = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"]
                .into_iter()
                .filter_map(|name| env::var(name).ok().filter(|v| !v.is_empty()));
            for value in locales {
                let mut names = value.split(':');
                if let Some(language) = names.find_map(Self::from_locale) {
                    return language;
                }
            }
            Self::English
        })
    }
    fn from_locale(locale: &str) -> Option<Self> {
        let name = locale.split(['.', '@']).next().unwrap_or_default();
        let (language, region) = name.split_once(['_', '-']).unwrap_or((name, ""));
        match (language, region) {
            ("en", _) => Some(Self::English),
            ("es", _) => Some(Self::Spanish),
            ("pt", "PT") => Some(Self::EuropeanPortuguese),
            ("pt", _) => Some(Self::BrazilianPortuguese),
            ("el", _) => Some(Self::Greek),
            _ => None,
        }
    }
    /// The locales whose translations of other software suit this language, best first.
    fn locales(self) -> &'static [&'static str] {
        match self {
            Self::English => &[],
            Self::Spanish => &["es"],
            Self::BrazilianPortuguese => &["pt_BR", "pt"],
            Self::Greek => &["el"],
            Self::EuropeanPortuguese => &["pt_PT", "pt"],
        }
    }
}

/// The system's translations of layout names, from its compiled gettext catalog. Empty where it
/// has none, which leaves the names in English.
pub(super) fn layout_names(language: Language) -> HashMap<String, String> {
    const DIRECTORIES: [&str; 2] = ["/usr/share/locale", "/usr/share/locale-langpack"];
    language
        .locales()
        .iter()
        .flat_map(|locale| DIRECTORIES.map(|directory| Path::new(directory).join(locale)))
        .find_map(|path| {
            parse_catalog(&fs::read(path.join("LC_MESSAGES/xkeyboard-config.mo")).ok()?)
        })
        .unwrap_or_default()
}

fn parse_catalog(bytes: &[u8]) -> Option<HashMap<String, String>> {
    const MAGIC: u32 = 0x9504_12de;
    let word = |at: usize| -> Option<usize> {
        let word = bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(u32::from_le_bytes(word) as usize)
    };
    if word(0)? != MAGIC as usize {
        return None;
    }
    let text = |table: usize, index: usize| {
        let entry = table.checked_add(index.checked_mul(8)?)?;
        let start = word(entry.checked_add(4)?)?;
        std::str::from_utf8(bytes.get(start..start.checked_add(word(entry)?)?)?).ok()
    };
    let (originals, translations) = (word(12)?, word(16)?);
    let mut names = HashMap::new();
    for index in 0..word(8)? {
        let (original, translation) = (text(originals, index)?, text(translations, index)?);
        if !original.is_empty() && !translation.is_empty() {
            names.insert(original.to_owned(), translation.to_owned());
        }
    }
    Some(names)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Message {
    WindowTitle,
    PageLayouts,
    PageShortcuts,
    PageAltCodes,
    YourLayouts,
    YourLayoutsNote,
    InUse,
    MoveUp,
    MoveDown,
    RemoveLayout,
    AddLayoutButton,
    Options,
    PerWindow,
    PerWindowNote,
    ShowFlags,
    ShowFlagsNote,
    KeyboardColors,
    KeyboardColorsNote,
    ThemeLight,
    ThemeDark,
    SystemKeyboard,
    Open,
    RestartKeyway,
    RestartKeywayNote,
    Restart,
    Restarted,
    RestartIncomplete,
    PartAgent,
    PartRouter,
    LayoutLimitReached,
    Switching,
    SwitchingNote,
    NextLayout,
    PreviousLayout,
    ReleaseNote,
    SwitchingOrder,
    OrderList,
    OrderRecent,
    JumpToLayout,
    JumpToLayoutNote,
    NotSet,
    AltCodes,
    AltCodesNote,
    TypeByCode,
    NumLock,
    NumLockNote,
    NumLockIgnored,
    NumLockRequired,
    HexCodes,
    HexCodesNote,
    UnicodeCodes,
    UnicodeCodesNote,
    CodePages,
    CodePagesNote,
    AddLayoutTitle,
    Cancel,
    Add,
    Added,
    SearchPlaceholder,
    CaptureTitle,
    CapturePrompt,
    CaptureHint,
    ClearShortcut,
    UnknownKey,
    NeedsMoreKeys,
    ShortcutInUse,
    SaveFailed,
    SystemKeyboardNote,
    MenuKeyboard,
    MenuLanguage,
    MenuSettings,
}

/// Returns the message in a language, as Keyway words it.
pub(super) const fn text(language: Language, message: Message) -> &'static str {
    use Language::{
        BrazilianPortuguese as Br, English as En, EuropeanPortuguese as Pt, Greek as El,
        Spanish as Es,
    };
    use Message as M;
    match message {
        M::WindowTitle => "Keyway",
        M::PageLayouts => match language {
            En => "Layouts",
            Es => "Distribuciones",
            Br => "Layouts",
            Pt => "Esquemas",
            El => "Διατάξεις",
        },
        M::PageShortcuts => match language {
            En => "Shortcuts",
            Es => "Atajos",
            Br | Pt => "Atalhos",
            El => "Συντομεύσεις",
        },
        M::PageAltCodes => match language {
            En => "Alt codes",
            Es => "Códigos Alt",
            Br | Pt => "Códigos Alt",
            El => "Κωδικοί Alt",
        },
        M::YourLayouts => match language {
            En => "Your layouts",
            Es => "Sus distribuciones",
            Br => "Seus layouts",
            Pt => "Os seus esquemas",
            El => "Οι διατάξεις σας",
        },
        M::YourLayoutsNote => match language {
            En => "Switching follows this order. The same list appears in the taskbar.",
            Es => "El cambio sigue este orden. La misma lista aparece en la barra de tareas.",
            Br => "A troca segue esta ordem. A mesma lista aparece na barra de tarefas.",
            Pt => "A troca segue esta ordem. A mesma lista aparece na barra de tarefas.",
            El => {
                "Η εναλλαγή ακολουθεί αυτή τη σειρά. Η ίδια λίστα εμφανίζεται στη γραμμή εργασιών."
            }
        },
        M::InUse => match language {
            En => "In use",
            Es => "En uso",
            Br | Pt => "Em uso",
            El => "Σε χρήση",
        },
        M::MoveUp => match language {
            En => "Move up",
            Es => "Subir",
            Br | Pt => "Mover para cima",
            El => "Μετακίνηση πάνω",
        },
        M::MoveDown => match language {
            En => "Move down",
            Es => "Bajar",
            Br | Pt => "Mover para baixo",
            El => "Μετακίνηση κάτω",
        },
        M::RemoveLayout => match language {
            En => "Remove layout",
            Es => "Quitar distribución",
            Br => "Remover layout",
            Pt => "Remover esquema",
            El => "Αφαίρεση διάταξης",
        },
        M::AddLayoutButton => match language {
            En => "Add layout…",
            Es => "Añadir distribución…",
            Br => "Adicionar layout…",
            Pt => "Adicionar esquema…",
            El => "Προσθήκη διάταξης…",
        },
        M::Options => match language {
            En => "Options",
            Es => "Opciones",
            Br | Pt => "Opções",
            El => "Επιλογές",
        },
        M::PerWindow => match language {
            En => "Remember the layout for each window",
            Es => "Recordar la distribución de cada ventana",
            Br => "Lembrar o layout de cada janela",
            Pt => "Lembrar o esquema de cada janela",
            El => "Απομνημόνευση της διάταξης για κάθε παράθυρο",
        },
        M::PerWindowNote => match language {
            En => "Each window keeps the layout you last used in it.",
            Es => "Cada ventana conserva la última distribución usada en ella.",
            Br => "Cada janela mantém o último layout usado nela.",
            Pt => "Cada janela mantém o último esquema usado nela.",
            El => "Κάθε παράθυρο κρατά τη διάταξη που χρησιμοποιήσατε τελευταία σε αυτό.",
        },
        M::ShowFlags => match language {
            En => "Show country flags",
            Es => "Mostrar banderas de países",
            Br | Pt => "Mostrar bandeiras dos países",
            El => "Εμφάνιση σημαιών χωρών",
        },
        M::ShowFlagsNote => match language {
            En => "Beside each layout's code, such as PT-BR, in the taskbar and here.",
            Es => "Junto al código de cada distribución, como ES-ES, en la barra de tareas y aquí.",
            Br => "Ao lado do código de cada layout, como PT-BR, na barra de tarefas e aqui.",
            Pt => "Ao lado do código de cada esquema, como PT-PT, na barra de tarefas e aqui.",
            El => "Δίπλα στον κωδικό κάθε διάταξης, όπως EL-GR, στη γραμμή εργασιών και εδώ.",
        },
        M::KeyboardColors => match language {
            En => "On-screen keyboard colors",
            Es => "Colores del teclado en pantalla",
            Br | Pt => "Cores do teclado virtual",
            El => "Χρώματα πληκτρολογίου οθόνης",
        },
        M::KeyboardColorsNote => match language {
            En => "The keyboard opens from Keyway's menu in the taskbar.",
            Es => "El teclado se abre desde el menú de Keyway en la barra de tareas.",
            Br | Pt => "O teclado abre pelo menu do Keyway na barra de tarefas.",
            El => "Το πληκτρολόγιο ανοίγει από το μενού του Keyway στη γραμμή εργασιών.",
        },
        M::ThemeLight => match language {
            En => "Light",
            Es => "Claro",
            Br | Pt => "Claro",
            El => "Φωτεινό",
        },
        M::ThemeDark => match language {
            En => "Dark",
            Es => "Oscuro",
            Br | Pt => "Escuro",
            El => "Σκούρο",
        },
        M::SystemKeyboard => match language {
            En => "System keyboard settings",
            Es => "Configuración del teclado del sistema",
            Br | Pt => "Configurações de teclado do sistema",
            El => "Ρυθμίσεις πληκτρολογίου του συστήματος",
        },
        M::Open => match language {
            En => "Open",
            Es => "Abrir",
            Br | Pt => "Abrir",
            El => "Άνοιγμα",
        },
        M::RestartKeyway => match language {
            En => "Restart Keyway",
            Es => "Reiniciar Keyway",
            Br | Pt => "Reiniciar o Keyway",
            El => "Επανεκκίνηση του Keyway",
        },
        M::RestartKeywayNote => match language {
            En => {
                "Loads the installed version again, as after an update. It may ask for an administrator's password."
            }
            Es => {
                "Vuelve a cargar la versión instalada, como tras una actualización. Puede pedir la contraseña de administrador."
            }
            Br => {
                "Carrega de novo a versão instalada, como após uma atualização. Pode pedir a senha de administrador."
            }
            Pt => {
                "Carrega de novo a versão instalada, como após uma atualização. Pode pedir a palavra-passe de administrador."
            }
            El => {
                "Φορτώνει ξανά την εγκατεστημένη έκδοση, όπως μετά από μια ενημέρωση. Μπορεί να ζητήσει τον κωδικό πρόσβασης ενός διαχειριστή."
            }
        },
        M::Restart => match language {
            En => "Restart",
            Es => "Reiniciar",
            Br | Pt => "Reiniciar",
            El => "Επανεκκίνηση",
        },
        M::Restarted => match language {
            En => "Restarted",
            Es => "Reiniciado",
            Br | Pt => "Reiniciado",
            El => "Έγινε επανεκκίνηση",
        },
        M::RestartIncomplete => match language {
            En => "Not everything was restarted.",
            Es => "No se reinició todo.",
            Br | Pt => "Nem tudo foi reiniciado.",
            El => "Δεν έγινε επανεκκίνηση όλων.",
        },
        M::PartAgent => match language {
            En => "User service",
            Es => "Servicio de usuario",
            Br => "Serviço do usuário",
            Pt => "Serviço do utilizador",
            El => "Υπηρεσία χρήστη",
        },
        M::PartRouter => match language {
            En => "System service",
            Es => "Servicio del sistema",
            Br | Pt => "Serviço do sistema",
            El => "Υπηρεσία συστήματος",
        },
        M::LayoutLimitReached => match language {
            En => "This desktop can't use more than four layouts.",
            Es => "Este escritorio no puede usar más de cuatro distribuciones.",
            Br => "Este ambiente não pode usar mais de quatro layouts.",
            Pt => "Este ambiente não pode usar mais de quatro esquemas.",
            El => {
                "Αυτή η επιφάνεια εργασίας δεν μπορεί να χρησιμοποιήσει πάνω από τέσσερις διατάξεις."
            }
        },
        M::Switching => match language {
            En => "Switching",
            Es => "Cambio de distribución",
            Br | Pt => "Troca",
            El => "Εναλλαγή",
        },
        M::SwitchingNote => match language {
            En => "Select a shortcut to press a new one.",
            Es => "Seleccione un atajo para definir otro.",
            Br | Pt => "Selecione um atalho para definir outro.",
            El => "Επιλέξτε μια συντόμευση για να ορίσετε νέα.",
        },
        M::NextLayout => match language {
            En => "Next layout",
            Es => "Distribución siguiente",
            Br => "Próximo layout",
            Pt => "Esquema seguinte",
            El => "Επόμενη διάταξη",
        },
        M::PreviousLayout => match language {
            En => "Previous layout",
            Es => "Distribución anterior",
            Br => "Layout anterior",
            Pt => "Esquema anterior",
            El => "Προηγούμενη διάταξη",
        },
        M::ReleaseNote => match language {
            En => "Shortcuts without a final key fire when you release them.",
            Es => "Los atajos sin tecla final se activan al soltar las teclas.",
            Br | Pt => "Atalhos sem tecla final são acionados ao soltar as teclas.",
            El => "Οι συντομεύσεις χωρίς τελικό πλήκτρο ενεργοποιούνται όταν αφήσετε τα πλήκτρα.",
        },
        M::SwitchingOrder => match language {
            En => "Switching order",
            Es => "Orden de cambio",
            Br | Pt => "Ordem de troca",
            El => "Σειρά εναλλαγής",
        },
        M::OrderList => match language {
            En => "List order",
            Es => "Orden de la lista",
            Br | Pt => "Ordem da lista",
            El => "Σειρά της λίστας",
        },
        M::OrderRecent => match language {
            En => "Most recent first",
            Es => "La más reciente primero",
            Br | Pt => "Mais recente primeiro",
            El => "Πρώτα η πιο πρόσφατη",
        },
        M::JumpToLayout => match language {
            En => "Jump to a layout",
            Es => "Ir a una distribución",
            Br => "Ir para um layout",
            Pt => "Ir para um esquema",
            El => "Μετάβαση σε διάταξη",
        },
        M::JumpToLayoutNote => match language {
            En => {
                "Optional shortcuts that select one layout directly. A layout that has one is left out of the switching above."
            }
            Es => {
                "Atajos opcionales que seleccionan una distribución directamente. Una distribución con atajo propio queda fuera del cambio de arriba."
            }
            Br => {
                "Atalhos opcionais que selecionam um layout diretamente. Um layout com atalho próprio fica de fora da troca acima."
            }
            Pt => {
                "Atalhos opcionais que selecionam um esquema diretamente. Um esquema com atalho próprio fica de fora da troca acima."
            }
            El => {
                "Προαιρετικές συντομεύσεις που επιλέγουν απευθείας μια διάταξη. Μια διάταξη με δική της συντόμευση μένει εκτός της παραπάνω εναλλαγής."
            }
        },
        M::NotSet => match language {
            En => "Not set",
            Es => "Sin definir",
            Br | Pt => "Não definido",
            El => "Δεν έχει οριστεί",
        },
        M::AltCodes => match language {
            En => "Alt codes",
            Es => "Códigos Alt",
            Br | Pt => "Códigos Alt",
            El => "Κωδικοί Alt",
        },
        M::AltCodesNote => match language {
            En => "Hold Left Alt, type digits on the keypad and release Alt.",
            Es => {
                "Mantenga pulsada la tecla Alt izquierda, escriba los dígitos en el teclado numérico y suelte Alt."
            }
            Br | Pt => "Segure o Alt esquerdo, digite no teclado numérico e solte o Alt.",
            El => {
                "Κρατήστε πατημένο το αριστερό Alt, πληκτρολογήστε τα ψηφία στο αριθμητικό πληκτρολόγιο και αφήστε το Alt."
            }
        },
        M::TypeByCode => match language {
            En => "Type characters by code",
            Es => "Escribir caracteres por código",
            Br | Pt => "Digitar caracteres por código",
            El => "Πληκτρολόγηση χαρακτήρων με κωδικό",
        },
        M::NumLock => "NumLock",
        M::NumLockNote => match language {
            En => "When the keypad accepts codes.",
            Es => "Cuándo acepta códigos el teclado numérico.",
            Br | Pt => "Quando o teclado numérico aceita códigos.",
            El => "Πότε το αριθμητικό πληκτρολόγιο δέχεται κωδικούς.",
        },
        M::NumLockIgnored => match language {
            En => "On or off",
            Es => "Activado o desactivado",
            Br | Pt => "Ligado ou desligado",
            El => "Ενεργό ή ανενεργό",
        },
        M::NumLockRequired => match language {
            En => "Only when on",
            Es => "Solo cuando está activado",
            Br | Pt => "Só quando ligado",
            El => "Μόνο όταν είναι ενεργό",
        },
        M::HexCodes => match language {
            En => "Hexadecimal codes",
            Es => "Códigos hexadecimales",
            Br | Pt => "Códigos hexadecimais",
            El => "Δεκαεξαδικοί κωδικοί",
        },
        M::HexCodesNote => match language {
            En => "Alt, keypad plus, then a hex Unicode value.",
            Es => {
                "Alt, el signo más del teclado numérico y después un valor Unicode en hexadecimal."
            }
            Br | Pt => "Alt, mais do teclado numérico e um valor Unicode em hexadecimal.",
            El => {
                "Alt, το συν του αριθμητικού πληκτρολογίου και μετά μια δεκαεξαδική τιμή Unicode."
            }
        },
        M::UnicodeCodes => match language {
            En => "Unicode above 255",
            Es => "Unicode por encima de 255",
            Br | Pt => "Unicode acima de 255",
            El => "Unicode πάνω από 255",
        },
        M::UnicodeCodesNote => match language {
            En => "Windows wraps larger codes around 256; this types them as Unicode instead.",
            Es => {
                "Windows reduce los códigos mayores a su resto entre 256; esta opción los escribe como Unicode."
            }
            Br | Pt => {
                "O Windows reinicia códigos maiores a cada 256; isto os digita como Unicode."
            }
            El => {
                "Τα Windows κρατούν από τους μεγαλύτερους κωδικούς το υπόλοιπο της διαίρεσης με το 256· αυτή η επιλογή τούς γράφει ως Unicode."
            }
        },
        M::CodePages => match language {
            En => "Code pages",
            Es => "Páginas de códigos",
            Br | Pt => "Páginas de código",
            El => "Κωδικοσελίδες",
        },
        M::CodePagesNote => match language {
            En => "Each layout decides which characters its codes produce.",
            Es => "Cada distribución decide qué caracteres producen sus códigos.",
            Br => "Cada layout decide quais caracteres seus códigos produzem.",
            Pt => "Cada esquema decide que caracteres os seus códigos produzem.",
            El => "Κάθε διάταξη ορίζει ποιους χαρακτήρες δίνουν οι κωδικοί της.",
        },
        M::AddLayoutTitle => match language {
            En => "Add layout",
            Es => "Añadir distribución",
            Br => "Adicionar layout",
            Pt => "Adicionar esquema",
            El => "Προσθήκη διάταξης",
        },
        M::Cancel => match language {
            En => "Cancel",
            Es => "Cancelar",
            Br | Pt => "Cancelar",
            El => "Ακύρωση",
        },
        M::Add => match language {
            En => "Add",
            Es => "Añadir",
            Br | Pt => "Adicionar",
            El => "Προσθήκη",
        },
        M::Added => match language {
            En => "Added",
            Es => "Añadida",
            Br | Pt => "Adicionado",
            El => "Προστέθηκε",
        },
        M::SearchPlaceholder => match language {
            En => "Search layouts",
            Es => "Buscar distribuciones",
            Br => "Pesquisar layouts",
            Pt => "Pesquisar esquemas",
            El => "Αναζήτηση διατάξεων",
        },
        M::CaptureTitle => match language {
            En => "Set shortcut",
            Es => "Definir atajo",
            Br | Pt => "Definir atalho",
            El => "Ορισμός συντόμευσης",
        },
        M::CapturePrompt => match language {
            En => "Press the new shortcut",
            Es => "Pulse el nuevo atajo",
            Br | Pt => "Pressione o novo atalho",
            El => "Πατήστε τη νέα συντόμευση",
        },
        M::CaptureHint => match language {
            En => "Esc cancels.",
            Es => "Esc cancela.",
            Br | Pt => "Esc cancela.",
            El => "Το Esc ακυρώνει.",
        },
        M::ClearShortcut => match language {
            En => "Clear",
            Es => "Borrar",
            Br | Pt => "Limpar",
            El => "Εκκαθάριση",
        },
        M::UnknownKey => match language {
            En => "That key can't be used in a shortcut. Try another.",
            Es => "Esa tecla no se puede usar en un atajo. Pruebe otra.",
            Br | Pt => "Essa tecla não pode ser usada em um atalho. Tente outra.",
            El => "Αυτό το πλήκτρο δεν μπορεί να χρησιμοποιηθεί σε συντόμευση. Δοκιμάστε άλλο.",
        },
        M::NeedsMoreKeys => match language {
            En => "That would stop the key from typing. Add Ctrl, Alt or Super.",
            Es => "Eso impediría que la tecla escribiera. Añada Ctrl, Alt o Super.",
            Br | Pt => "Isso impediria a tecla de digitar. Adicione Ctrl, Alt ou Super.",
            El => "Έτσι το πλήκτρο θα έπαυε να γράφει. Προσθέστε Ctrl, Alt ή Super.",
        },
        M::ShortcutInUse => match language {
            En => "That shortcut is already in use. Try another.",
            Es => "Ese atajo ya está en uso. Pruebe otro.",
            Br | Pt => "Esse atalho já está em uso. Tente outro.",
            El => "Αυτή η συντόμευση χρησιμοποιείται ήδη. Δοκιμάστε άλλη.",
        },
        M::SaveFailed => match language {
            En => "Couldn't save your settings.",
            Es => "No se pudo guardar la configuración.",
            Br | Pt => "Não foi possível salvar as configurações.",
            El => "Δεν ήταν δυνατή η αποθήκευση των ρυθμίσεων.",
        },
        M::SystemKeyboardNote => match language {
            En => "Sticky, slow and bounce keys, mouse keys and the system's own shortcuts.",
            Es => "Teclas especiales, lentas y de rebote, ratón por teclado y atajos del sistema.",
            Br => {
                "Teclas de aderência, lentas e de repercussão, mouse pelo teclado e atalhos do sistema."
            }
            Pt => "Teclas presas, lentas e de ressalto, rato pelo teclado e atalhos do sistema.",
            El => {
                "Κολλημένα, αργά και αναπηδώντα πλήκτρα, ποντίκι από το πληκτρολόγιο και συντομεύσεις του συστήματος."
            }
        },
        M::MenuKeyboard => match language {
            En => "On-screen keyboard",
            Es => "Teclado en pantalla",
            Br | Pt => "Teclado virtual",
            El => "Πληκτρολόγιο οθόνης",
        },
        M::MenuLanguage => match language {
            En => "Language",
            Es | Br | Pt => "Idioma",
            El => "Γλώσσα",
        },
        M::MenuSettings => match language {
            En => "Keyway settings",
            Es => "Configuración de Keyway",
            Br => "Configurações do Keyway",
            Pt => "Definições do Keyway",
            El => "Ρυθμίσεις του Keyway",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locales_choose_keyways_languages() {
        assert_eq!(
            Language::from_locale("pt_BR.UTF-8"),
            Some(Language::BrazilianPortuguese)
        );
        assert_eq!(
            Language::from_locale("pt_PT@euro"),
            Some(Language::EuropeanPortuguese)
        );
        assert_eq!(Language::from_locale("ja_JP"), None);
        assert_eq!(Language::current(Some("el")), Language::Greek);
        assert!(parse_catalog(b"not a catalog").is_none());
    }
}
