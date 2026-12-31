//! Открытие Excel-файла и подсветка найденной строки через COM.
//!
//! Модуль использует `excel-com` для подключения к уже запущенному Excel
//! или создания нового экземпляра. Книга не закрывается при переключении
//! между результатами — предыдущая подсветка снимается, новая ставится.
#![allow(unsafe_code)]

use anyhow::{Context, Result};
use excel_com::{AttachOptions, AttachedApplication, ComApartment, ExcelSession, OwnedApplication};
use std::cell::RefCell;
use std::path::{Path, PathBuf};

/// Информация о последней подсвеченной строке, чтобы снять её при следующем клике.
#[derive(Clone)]
struct LastHighlight {
    path: PathBuf,
    sheet: String,
    row: u32,
}

thread_local! {
    static LAST_HIGHLIGHT: RefCell<Option<LastHighlight>> = RefCell::new(None);
}

/// Открывает книгу (или использует уже открытую) и подсвечивает строку `row`
/// на листе `sheet_name`. Возвращает `Ok(())` при успехе.
pub fn open_and_highlight(path: &Path, sheet_name: &str, row: u32) -> Result<()> {
    // 1. Инициализируем COM в текущем потоке (должен быть STA).
    let apartment = ComApartment::sta().context("Не удалось инициализировать COM")?;

    // 2. Пытаемся подключиться к уже запущенному Excel, чтобы не открывать новый процесс.
 let session = match AttachedApplication::attach(&apartment, &AttachOptions::default()) {
    Ok(attached) => ExcelSession::Attached(attached),
    Err(_) => ExcelSession::Owned(
        OwnedApplication::new(&apartment)
            .context("Не удалось запустить Excel. Убедитесь, что он установлен.")?
    ),
    };

    // 3. Ищем уже открытую книгу с таким путём, иначе открываем.
    let workbooks = session.workbooks().context("Не удалось получить список книг")?;
    let mut target_workbook = None;
    for wb in workbooks.iter()? {
        let wb = wb?;
        let full_name = wb.full_name().unwrap_or_default();
        if Path::new(&full_name) == path {
            target_workbook = Some(wb);
            break;
        }
    }
    let workbook = match target_workbook {
        Some(wb) => wb,
        None => workbooks
            .open(path)
            .with_context(|| format!("Не удалось открыть файл: {}", path.display()))?,
    };

    // 4. Находим нужный лист.
    let worksheets = workbook.worksheets().context("Не удалось получить листы")?;
    let worksheet = worksheets
        .get(sheet_name)
        .with_context(|| format!("Лист '{}' не найден", sheet_name))?;

    // 5. Снимаем предыдущую подсветку, если она была в этой же книге и на этом же листе.
    LAST_HIGHLIGHT.with(|cell| {
        if let Some(prev) = cell.borrow().as_ref() {
            if prev.path == path && prev.sheet == sheet_name {
                if let Ok(prev_ws) = worksheets.get(&prev.sheet) {
                    if let Ok(prev_range) = prev_ws.range(&format!("A{}:Z{}", prev.row, prev.row)) {
                        let _ = prev_range.set_interior_color(0xFFFFFF); // белый
                    }
                }
            }
        }
    });

    // 6. Подсвечиваем новую строку (жёлтый цвет).
    let range = worksheet
        .range(&format!("A{}:Z{}", row, row))
        .with_context(|| format!("Не удалось выделить строку {}", row))?;
    range
        .set_interior_color(0xFFFF00)
        .context("Не удалось установить цвет подсветки")?;

    // 7. Активируем окно Excel и выделяем первую ячейку строки.
    let _ = app.visible(true);
    let _ = worksheet.range(&format!("A{}", row)).and_then(|r| r.select());

    // 8. Запоминаем новую подсветку.
    LAST_HIGHLIGHT.with(|cell| {
        *cell.borrow_mut() = Some(LastHighlight {
            path: path.to_path_buf(),
            sheet: sheet_name.to_string(),
            row,
        });
    });

    Ok(())
}