use crate::config::{AppConfig, BookConfig};
use crate::db;
use calamine::{open_workbook_auto, DataType, Reader};
use rusqlite::{params, Connection};
use std::fs;
use std::path::Path;

/// Результат полного обновления кэша.
pub struct RefreshSummary {
    pub message: String,
    pub books: i64,
    pub cells: i64,
}

/// Обновить все книги из конфигурации.
///
/// `on_status` используется для отправки текста статуса в UI.
/// Эта функция выполняется в отдельном потоке, поэтому UI не зависает.
pub fn refresh_all<F>(config: AppConfig, on_status: F) -> anyhow::Result<RefreshSummary>
where
    F: FnMut(String),
{
    refresh_books(&config.books, on_status)
}

/// Обновить только книги, имена которых перечислены в `selected`.
pub fn refresh_selected<F>(
    config: AppConfig,
    selected: &[String],
    on_status: F,
) -> anyhow::Result<RefreshSummary>
where
    F: FnMut(String),
{
    let books: Vec<_> = config
        .books
        .iter()
        .filter(|b| selected.iter().any(|name| name == &b.name))
        .cloned()
        .collect();

    if books.is_empty() {
        return Err(anyhow::anyhow!(
            "Не выбрана ни одна книга. Отметьте книги галочками."
        ));
    }

    refresh_books(&books, on_status)
}

/// Общий движок обновления: читает список книг и обновляет кэш.
fn refresh_books<F>(books: &[BookConfig], mut on_status: F) -> anyhow::Result<RefreshSummary>
where
    F: FnMut(String),
{
    let mut conn = db::open()?;

    let total = books.len();
    let mut ok = 0;
    let mut failed = 0;

    for (idx, book) in books.iter().enumerate() {
        on_status(format!(
            "Книга {}/{}: проверяю '{}'",
            idx + 1,
            total,
            book.name
        ));

        match index_book(&mut conn, &book.name, &book.path, &mut on_status) {
            Ok(rows) => {
                ok += 1;
                on_status(format!(
                    "Книга '{}' обновлена. Непустых строк: {}.",
                    book.name, rows
                ));
            }
            Err(e) => {
                failed += 1;
                on_status(format!("Книга '{}' недоступна: {}", book.name, e));
            }
        }
    }

    let counts = db::counts(&conn)?;

    let message = format!(
        "Обновление завершено. Успешно: {}, с ошибками: {}. Книг в кэше: {}, ячеек в индексе: {}.",
        ok, failed, counts.books, counts.cells
    );

    Ok(RefreshSummary {
        message,
        books: counts.books,
        cells: counts.cells,
    })
}

/// Обработать одну книгу.
fn index_book(
    conn: &mut Connection,
    name: &str,
    path: &str,
    on_status: &mut dyn FnMut(String),
) -> anyhow::Result<i64> {
    let book_id = upsert_book(conn, name, path)?;

    set_book_status(conn, book_id, "indexing", None)?;

    if !Path::new(path).exists() {
        let msg = "файл не найден";
        set_book_status(conn, book_id, "missing", Some(msg))?;
        return Err(anyhow::anyhow!(msg));
    }

    match read_and_store_book(conn, book_id, path, on_status) {
        Ok((file_mtime, file_size, row_count)) => {
            set_book_ok(conn, book_id, &file_mtime, file_size, row_count)?;
            Ok(row_count)
        }
        Err(e) => {
            let err_text = e.to_string();
            set_book_status(conn, book_id, "error", Some(&err_text))?;
            Err(e)
        }
    }
}

/// Прочитать книгу и сохранить её ячейки в SQLite.
fn read_and_store_book(
    conn: &mut Connection,
    book_id: i64,
    path: &str,
    on_status: &mut dyn FnMut(String),
) -> anyhow::Result<(String, i64, i64)> {
    // Информация о файле: дата изменения и размер.
    let metadata = fs::metadata(path)?;
    let modified = metadata.modified()?;
    let modified_local: chrono::DateTime<chrono::Local> = modified.into();
    let file_mtime = modified_local.format("%Y-%m-%d %H:%M:%S").to_string();
    let file_size = metadata.len() as i64;

    // Открываем Excel-файл.
    let mut workbook = open_workbook_auto(path)?;

    // Получаем список всех листов.
    let sheet_names: Vec<String> = workbook
        .sheet_names()
        .iter()
        .map(|s| s.to_string())
        .collect();

    let mut non_empty_rows: i64 = 0;

    // Начинаем транзакцию: так вставка в базу работает намного быстрее.
    let tx = conn.transaction()?;

    // Старые ячейки этой книги удаляем перед повторной загрузкой.
    tx.execute("DELETE FROM cells WHERE book_id = ?1", params![book_id])?;

    {
        let mut stmt = tx.prepare(
            "INSERT INTO cells (book_id, sheet, row_num, col_num, text, text_lower)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;

        for sheet_name in sheet_names {
            on_status(format!("Читаю лист '{}'...", sheet_name));

            // Если какой-то лист не читается, пропускаем его.
            // Например, это может быть служебный лист или лист с диаграммой.
            let range = match workbook.worksheet_range(&sheet_name) {
                Ok(range) => range,
                Err(_) => continue,
            };

            for (row_idx, row) in range.rows().enumerate() {
                let mut row_has_data = false;

                for (col_idx, cell) in row.iter().enumerate() {
                    let raw_text = cell_to_text(cell);
                    let text = raw_text.trim();

                    if text.is_empty() {
                        continue;
                    }

                    row_has_data = true;

                    stmt.execute(params![
                        book_id,
                        sheet_name,
                        row_idx as i64 + 1,
                        col_idx as i64 + 1,
                        text,
                        text.to_lowercase()
                    ])?;
                }

                if row_has_data {
                    non_empty_rows += 1;
                }
            }
        }
    }

    tx.commit()?;

    Ok((file_mtime, file_size, non_empty_rows))
}

/// Преобразовать ячейку Excel в обычный текст.
fn cell_to_text(cell: &calamine::Data) -> String {
    if cell.is_empty() {
        return String::new();
    }

    cell.to_string()
}

/// Добавить книгу в таблицу books или обновить её запись.
fn upsert_book(conn: &mut Connection, name: &str, path: &str) -> anyhow::Result<i64> {
    conn.execute(
        "INSERT INTO books (name, path, status)
         VALUES (?1, ?2, 'unknown')
         ON CONFLICT(path) DO UPDATE SET
             name = excluded.name,
             status = 'unknown',
             error_message = NULL",
        params![name, path],
    )?;

    let id = conn.query_row(
        "SELECT id FROM books WHERE path = ?1",
        params![path],
        |row| row.get(0),
    )?;

    Ok(id)
}

/// Установить статус книги.
fn set_book_status(
    conn: &mut Connection,
    book_id: i64,
    status: &str,
    error_message: Option<&str>,
) -> anyhow::Result<()> {
    let updated_at = now_string();

    conn.execute(
        "UPDATE books
         SET status = ?1,
             error_message = ?2,
             updated_at = ?3
         WHERE id = ?4",
        params![status, error_message, updated_at, book_id],
    )?;

    Ok(())
}

/// Отметить книгу как успешно обработанную.
fn set_book_ok(
    conn: &mut Connection,
    book_id: i64,
    file_mtime: &str,
    file_size: i64,
    row_count: i64,
) -> anyhow::Result<()> {
    let updated_at = now_string();

    conn.execute(
        "UPDATE books
         SET file_mtime = ?1,
             file_size = ?2,
             row_count = ?3,
             updated_at = ?4,
             status = 'ok',
             error_message = NULL
         WHERE id = ?5",
        params![file_mtime, file_size, row_count, updated_at, book_id],
    )?;

    Ok(())
}

/// Текущее время в понятном формате.
fn now_string() -> String {
    chrono::Local::now()
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}