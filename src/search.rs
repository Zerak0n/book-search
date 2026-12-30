use rusqlite::params;

/// Одна найденная ячейка.
///
/// Мы храним не только текст, но и путь к книге,
/// чтобы потом открыть нужный файл в Excel.
#[derive(Debug, Clone)]
pub struct FoundCell {
    pub book_name: String,
    pub book_path: String,
    pub sheet: String,
    pub row_num: i64,
    pub col_num: i64,
    pub text: String,
}

/// Ищет подстроку по всем проиндексированным ячейкам.
///
/// Поиск регистронезависимый, потому что:
/// 1. При индексации мы сохранили текст в нижнем регистре в поле `text_lower`.
/// 2. Здесь мы переводим запрос пользователя в нижний регистр.
pub fn search(query: &str, limit: u32) -> anyhow::Result<Vec<FoundCell>> {
    let query = query.trim();

    if query.is_empty() {
        return Ok(Vec::new());
    }

    let conn = crate::db::open()?;

    let lower = query.to_lowercase();

    // Оборачиваем в %...%, чтобы искать подстроку.
    // Специальные символы LIKE экранируем.
    let pattern = format!("%{}%", escape_like(&lower));

    let mut stmt = conn.prepare(
        r#"
        SELECT
            b.name,
            b.path,
            c.sheet,
            c.row_num,
            c.col_num,
            c.text
        FROM cells c
        JOIN books b ON b.id = c.book_id
        WHERE c.text_lower LIKE ?1 ESCAPE '\'
        ORDER BY
            b.name,
            c.sheet,
            c.row_num,
            c.col_num
        LIMIT ?2
        "#,
    )?;

    let rows = stmt.query_map(params![pattern, limit as i64], |row| {
        Ok(FoundCell {
            book_name: row.get(0)?,
            book_path: row.get(1)?,
            sheet: row.get(2)?,
            row_num: row.get(3)?,
            col_num: row.get(4)?,
            text: row.get(5)?,
        })
    })?;

    let mut result = Vec::new();

    for row in rows {
        result.push(row?);
    }

    Ok(result)
}

/// Экранирует служебные символы SQL LIKE:
/// % _ и сам экранирующий символ \
fn escape_like(input: &str) -> String {
    input
        .replace("\\", "\\\\")
        .replace("%", "\\%")
        .replace("_", "\\_")
}

/// Делает короткий фрагмент текста вокруг совпадения.
///
/// Например, если ячейка содержит очень длинный текст,
/// в таблице не нужно показывать все 10 000 символов.
/// Мы показываем примерно тот кусок, где найдено совпадение.
pub fn make_fragment(text: &str, query_lower: &str) -> String {
    let text = text.trim();

    if text.is_empty() {
        return String::new();
    }

    let total_chars = text.chars().count();
    let lower = text.to_lowercase();

    let max_fragment_chars = 160usize;

    let (start, take) = if query_lower.is_empty() {
        (0, max_fragment_chars.min(total_chars))
    } else if let Some(byte_pos) = lower.find(query_lower) {
        // Примерная позиция совпадения в символах.
        // Для большинства языков, включая русский, этого достаточно.
        let approx_match_char = lower[..byte_pos].chars().count();
        let approx_match_char = approx_match_char.min(total_chars.saturating_sub(1));

        // Начинаем показ немного до совпадения, чтобы был виден контекст.
        let start = approx_match_char.saturating_sub(45);

        let match_len = query_lower.chars().count().max(1);
        let take = (match_len + 110).min(max_fragment_chars);

        (start, take)
    } else {
        (0, max_fragment_chars.min(total_chars))
    };

    let mut fragment: String = text.chars().skip(start).take(take).collect();

    if start > 0 {
        fragment.insert(0, '…');
    }

    if start + take < total_chars {
        fragment.push('…');
    }

    fragment
}