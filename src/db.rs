use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};

/// Сколько объектов сейчас в кэше
pub struct CacheCounts {
    pub books: i64,
    pub cells: i64,
}

/// Возвращает путь к файлу кэша.
///
/// Во время разработки, если рядом есть config.toml,
/// база создаётся в папке проекта.
///
/// В готовой программе, если положить config.toml рядом с exe,
/// база будет создаваться рядом с exe.
pub fn db_file_path() -> PathBuf {
    let file_name = "book-search-cache.sqlite";

    // Если видим конфиг в текущей папке, значит мы, скорее всего,
    // находимся в папке проекта.
    if Path::new("config.toml").exists() {
        return PathBuf::from(file_name);
    }

    // Иначе пробуем положить базу рядом с exe-файлом.
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(dir) = exe_path.parent() {
            return dir.join(file_name);
        }
    }

    // Запасной вариант.
    PathBuf::from(file_name)
}

/// Открывает базу данных и создаёт нужные таблицы, если их ещё нет.
pub fn open() -> anyhow::Result<Connection> {
    let path = db_file_path();

    let conn = Connection::open(&path)?;

    // Включаем поддержку внешних ключей.
    conn.pragma_update(None, "foreign_keys", 1)?;

    // Немного ускоряем работу базы.
    // Это безопасно для нашей задачи, так как программа может просто
    // пересоздать кэш, если файл базы повредится.
    conn.pragma_update(None, "synchronous", 1)?;
    conn.pragma_update(None, "temp_store", 2)?;

    create_schema(&conn)?;

    Ok(conn)
}

/// Создаёт структуру базы данных.
fn create_schema(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "
        -- Таблица книг.
        -- Одна строка = один Excel-файл.
        CREATE TABLE IF NOT EXISTS books (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            path TEXT NOT NULL UNIQUE,
            file_mtime TEXT,
            file_size INTEGER,
            row_count INTEGER,
            updated_at TEXT,
            status TEXT NOT NULL DEFAULT 'unknown',
            error_message TEXT
        );

        -- Таблица ячеек.
        -- Одна строка = одна текстовая ячейка из книги.
        CREATE TABLE IF NOT EXISTS cells (
            id INTEGER PRIMARY KEY,
            book_id INTEGER NOT NULL REFERENCES books(id) ON DELETE CASCADE,
            sheet TEXT NOT NULL,
            row_num INTEGER NOT NULL,
            col_num INTEGER NOT NULL,
            text TEXT NOT NULL,
            text_lower TEXT NOT NULL
        );

        -- Индексы для ускорения работы с базой.
        CREATE INDEX IF NOT EXISTS idx_cells_book
            ON cells(book_id);

        CREATE INDEX IF NOT EXISTS idx_cells_book_sheet_row
            ON cells(book_id, sheet, row_num);
        ",
    )?;

    Ok(())
}

/// Сведения о книге для окна обновления.
pub struct BookInfo {
    pub path: String,
    pub status: String,
    pub updated_at: Option<String>,
    pub error_message: Option<String>,
}

/// Читает статусы всех книг, которые когда-либо сканировались.
pub fn book_infos() -> anyhow::Result<Vec<BookInfo>> {
    let conn = open()?;

    let mut stmt = conn.prepare(
        "SELECT path, status, updated_at, error_message FROM books",
    )?;

    let rows = stmt.query_map([], |row| {
        Ok(BookInfo {
            path: row.get(0)?,
            status: row.get(1)?,
            updated_at: row.get(2)?,
            error_message: row.get(3)?,
        })
    })?;

    let mut result = Vec::new();
    for row in rows {
        result.push(row?);
    }
    Ok(result)
}

/// Все непустые ячейки одной строки листа: (номер колонки, текст).
/// Нужно, чтобы нарисовать картинку целой строки без открытия Excel.
pub fn row_texts(book_path: &str, sheet: &str, row_num: i64) -> anyhow::Result<Vec<(i64, String)>> {
    let conn = open()?;

    let mut stmt = conn.prepare(
        "SELECT c.col_num, c.text
         FROM cells c
         JOIN books b ON b.id = c.book_id
         WHERE b.path = ?1 AND c.sheet = ?2 AND c.row_num = ?3
         ORDER BY c.col_num",
    )?;

    let rows = stmt.query_map(params![book_path, sheet, row_num], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?;

    let mut result = Vec::new();
    for row in rows {
        result.push(row?);
    }
    Ok(result)
}

/// Возвращает количество книг и ячеек в кэше.
pub fn counts(conn: &Connection) -> anyhow::Result<CacheCounts> {
    let books: i64 = conn.query_row(
        "SELECT COUNT(*) FROM books",
        [],
        |row| row.get(0),
    )?;

    let cells: i64 = conn.query_row(
        "SELECT COUNT(*) FROM cells",
        [],
        |row| row.get(0),
    )?;

    Ok(CacheCounts { books, cells })
}