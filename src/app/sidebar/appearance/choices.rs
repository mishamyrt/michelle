use super::*;

pub(super) const DEFAULT_ICON: &str = "cube";
pub(super) const DEFAULT_COLOR: &str = Theme::SIDEBAR_SWATCHES[0].0;

// Display order doubles as the keyboard order. Search matches SF names and common aliases.
pub(super) const ICONS: &[(&str, &str)] = &[
    (DEFAULT_ICON, "project box default проект куб по умолчанию"),
    ("terminal", "shell cli консоль терминал"),
    (
        "chevron.left.forwardslash.chevron.right",
        "code dev код разработка",
    ),
    ("command", "shortcut команда клавиши"),
    ("cpu", "chip processor чип процессор"),
    ("arrow.triangle.branch", "git ветка"),
    ("wrench.and.screwdriver", "tools инструменты"),
    ("gearshape", "settings настройки шестерня"),
    ("app", "приложение"),
    ("macwindow", "desktop окно"),
    ("laptopcomputer", "mac ноутбук компьютер"),
    ("iphone", "mobile телефон"),
    ("globe", "web site сайт глобус"),
    ("server.rack", "backend сервер"),
    ("cloud", "облако"),
    ("externaldrive", "storage диск"),
    ("textformat", "font type шрифт текст"),
    ("paintbrush", "design кисть дизайн"),
    ("square.3.layers.3d", "design слои дизайн"),
    ("pencil", "edit карандаш"),
    ("photo", "image фото изображение"),
    ("film", "video кино видео"),
    ("waveform", "sound audio звук аудио"),
    ("music.note", "audio музыка нота"),
    ("bubble.left", "chat диалог чат"),
    ("envelope", "mail почта письмо"),
    ("book", "docs книга документация"),
    ("doc.text", "file файл документ"),
    ("calendar", "дата календарь"),
    ("chart.bar", "graph data график данные"),
    ("function", "math функция"),
    ("brain", "ai ml мозг ии"),
    ("shippingbox", "package коробка пакет"),
    ("tray", "inbox лоток"),
    ("lock", "security замок"),
    ("key", "ssh ключ"),
    ("shield", "security защита щит"),
    ("scope", "target цель"),
    ("gamecontroller", "game игра геймпад"),
    ("house", "home дом"),
    ("bolt", "lightning молния"),
    ("sparkles", "magic искры"),
    ("star", "звезда"),
    ("heart", "сердце"),
    ("leaf", "лист"),
    ("flame", "fire огонь"),
    ("moon", "луна"),
    ("sun.max", "солнце"),
    ("network", "internet сеть интернет"),
    ("wifi", "wireless вайфай связь"),
    (
        "antenna.radiowaves.left.and.right",
        "radio broadcast антенна радио",
    ),
    ("link", "url ссылка"),
    ("qrcode", "qr код"),
    ("barcode", "штрихкод"),
    ("switch.2", "toggle переключатели"),
    (
        "slider.horizontal.3",
        "settings controls настройки ползунки",
    ),
    ("keyboard", "клавиатура"),
    ("display", "screen monitor экран монитор"),
    ("ipad", "tablet планшет"),
    ("applewatch", "watch часы"),
    ("printer", "print печать принтер"),
    ("memorychip", "ram память"),
    ("cable.connector", "usb кабель"),
    ("powerplug", "power plug вилка питание"),
    ("folder", "directory папка каталог"),
    ("doc.zipper", "zip archive архив"),
    ("list.bullet", "tasks список задачи"),
    ("checkmark.circle", "done готово галочка"),
    ("bookmark", "save закладка"),
    ("tag", "label тег метка"),
    ("paperclip", "attachment скрепка вложение"),
    ("magnifyingglass", "search find поиск лупа"),
    ("clock", "time время часы"),
    ("timer", "таймер"),
    ("hourglass", "time песочные часы"),
    ("bell", "notification уведомление колокольчик"),
    ("person.2", "people team люди команда"),
    ("briefcase", "work business работа портфель"),
    ("building.2", "office city здания офис"),
    ("graduationcap", "school education учеба обучение"),
    ("camera", "photo камера фото"),
    ("video", "video call видео звонок"),
    ("mic", "microphone микрофон"),
    ("headphones", "audio наушники"),
    ("speaker.wave.2", "volume sound звук динамик"),
    ("play.rectangle", "player video плеер видео"),
    ("scissors", "cut ножницы"),
    ("eyedropper", "color цвет пипетка"),
    ("cart", "shop store магазин корзина"),
    ("bag", "shopping покупки пакет"),
    ("creditcard", "payment карта платежи"),
    ("banknote", "money finance деньги финансы"),
    ("chart.pie", "stats диаграмма статистика"),
    ("percent", "discount процент скидка"),
    ("gift", "present подарок"),
    ("trophy", "award prize кубок награда"),
    ("map", "navigation карта навигация"),
    ("location", "gps position геопозиция"),
    ("mappin", "place точка метка"),
    ("airplane", "travel самолет полет"),
    ("car", "auto машина автомобиль"),
    ("bicycle", "bike велосипед"),
    ("tram", "train transport трамвай поезд"),
    ("paperplane", "send отправить самолетик"),
    ("atom", "science наука атом"),
    ("testtube.2", "lab experiment пробирки лаборатория"),
    ("puzzlepiece", "plugin extension плагин пазл"),
    ("dice", "game игра кости"),
    ("pawprint", "pet лапа животные"),
    ("drop", "water вода капля"),
    ("snowflake", "winter snow зима снег снежинка"),
    ("infinity", "loop цикл бесконечность"),
];

impl SidebarGroup {
    pub(in crate::app::sidebar) fn icon(
        self,
        state: &PersistedState,
        theme: &Theme,
    ) -> (&'static str, Hsla) {
        match self {
            Self::Project(id) => (
                project_icon(state, id),
                theme.sidebar_icon_color(
                    state
                        .project_icon_colors
                        .get(&id)
                        .map_or(DEFAULT_COLOR, String::as_str),
                ),
            ),
            Self::Projectless => ("bubble.left", theme.accent),
        }
    }
}

fn project_icon(state: &PersistedState, id: Uuid) -> &'static str {
    state
        .project_icons
        .get(&id)
        .and_then(|name| {
            ICONS
                .iter()
                .find(|(symbol, _)| symbol == name)
                .map(|item| item.0)
        })
        .unwrap_or(DEFAULT_ICON)
}

pub(super) fn matching_icons(query: &str) -> Vec<&'static str> {
    let query = query.trim().to_lowercase();
    ICONS
        .iter()
        .filter_map(|&(name, aliases)| {
            (name.contains(&query) || aliases.contains(&query)).then_some(name)
        })
        .collect()
}

pub(super) fn color_label(name: &str) -> String {
    match name {
        "blue" => tr!("sidebar.color_blue"),
        "violet" => tr!("sidebar.color_violet"),
        "pink" => tr!("sidebar.color_pink"),
        "red" => tr!("sidebar.color_red"),
        "orange" => tr!("sidebar.color_orange"),
        "green" => tr!("sidebar.color_green"),
        "teal" => tr!("sidebar.color_teal"),
        "gray" => tr!("sidebar.color_gray"),
        _ => tr!("common.default"),
    }
}

#[derive(Clone, Copy)]
pub(in crate::app::sidebar) enum AppearanceTarget {
    Project(Uuid),
    ProjectColor(Uuid),
    Folder(Uuid),
}

impl AppearanceTarget {
    pub(super) fn row(self) -> SidebarRow {
        match self {
            Self::Project(id) | Self::ProjectColor(id) => {
                SidebarRow::Header(SidebarGroup::Project(id))
            }
            Self::Folder(id) => SidebarRow::Collection(SidebarCollection::Group(id)),
        }
    }

    pub(super) fn selected(self, state: &PersistedState) -> &'static str {
        match self {
            Self::Project(id) => return project_icon(state, id),
            Self::ProjectColor(id) => state.project_icon_colors.get(&id),
            Self::Folder(id) => state.sidebar_folder_colors.get(&id),
        }
        .and_then(|name| {
            Theme::SIDEBAR_SWATCHES
                .iter()
                .find(|(key, _, _)| key == name)
                .map(|entry| entry.0)
        })
        .unwrap_or(DEFAULT_COLOR)
    }

    pub(super) fn apply(self, state: &mut PersistedState, choice: &str) {
        let (map, id) = match self {
            Self::Project(id) => (&mut state.project_icons, id),
            Self::Folder(id) => (&mut state.sidebar_folder_colors, id),
            Self::ProjectColor(id) => (&mut state.project_icon_colors, id),
        };
        if matches!(choice, DEFAULT_ICON | DEFAULT_COLOR) {
            map.remove(&id);
        } else {
            map.insert(id, choice.to_owned());
        }
    }
}
