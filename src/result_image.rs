// Рисует найденную строку таблицы как картинку и кладёт её в буфер обмена.
//
// Excel-файл при этом НЕ открывается: все данные берутся из кэша программы.
// Картинка рисуется 자체ными средствами (шрифт берётся из системных шрифтов
// Windows), поэтому оформление получается аккуратным, но не повторяет
// оригинальные цвета и стили самого Excel.

use ab_glyph::{Font, FontVec, PxScale, ScaleFont};
use anyhow::{anyhow, Context};
use arboard::{Clipboard, ImageData};
use image::{Rgba, RgbaImage};
use imageproc::drawing::{draw_filled_rect_mut, draw_text_mut};
use imageproc::rect::Rect;
use std::borrow::Cow;
use std::collections::BTreeMap;

use crate::db;
use crate::search::FoundCell;

// Все размеры — в пикселях готовой картинки.
// Картинка рисуется в двойном масштабе, чтобы текст был чётким.
const MARGIN: f32 = 36.0;
const TITLE_SIZE: f32 = 30.0;
const META_SIZE: f32 = 22.0;
const CELL_SIZE: f32 = 24.0;
const LINE_H: f32 = 34.0;
const PAD_X: f32 = 18.0;
const PAD_Y: f32 = 14.0;
const COL_MIN: f32 = 130.0;
const COL_MAX: f32 = 460.0;
const TABLE_MAX_W: f32 = 2600.0;
const MAX_COLS: usize = 30;
const MAX_LINES: usize = 6;

struct Colors {
    card: Rgba<u8>,
    border: Rgba<u8>,
    text: Rgba<u8>,
    sub: Rgba<u8>,
    header_bg: Rgba<u8>,
    grid: Rgba<u8>,
    highlight: Rgba<u8>,
}

fn colors(dark: bool) -> Colors {
    if dark {
        Colors {
            card: Rgba([43, 43, 43, 255]),
            border: Rgba([70, 70, 70, 255]),
            text: Rgba([240, 240, 240, 255]),
            sub: Rgba([185, 185, 185, 255]),
            header_bg: Rgba([51, 51, 51, 255]),
            grid: Rgba([64, 64, 64, 255]),
            highlight: Rgba([23, 51, 71, 255]),
        }
    } else {
        Colors {
            card: Rgba([255, 255, 255, 255]),
            border: Rgba([214, 214, 214, 255]),
            text: Rgba([27, 27, 27, 255]),
            sub: Rgba([96, 96, 96, 255]),
            header_bg: Rgba([245, 245, 245, 255]),
            grid: Rgba([224, 224, 224, 255]),
            highlight: Rgba([232, 242, 251, 255]),
        }
    }
}

/// Загружает системный шрифт Windows (Segoe UI, запасной — Arial).
fn load_font(bold: bool) -> anyhow::Result<FontVec> {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
    let names: &[&str] = if bold {
        &["segoeuib.ttf", "arialbd.ttf", "segoeui.ttf"]
    } else {
        &["segoeui.ttf", "arial.ttf"]
    };

    for name in names {
        let path = std::path::Path::new(&root).join("Fonts").join(name);
        if let Ok(bytes) = std::fs::read(&path) {
            if let Ok(font) = FontVec::try_from_vec(bytes) {
                return Ok(font);
            }
        }
    }

    Err(anyhow!("Не найден системный шрифт для рисования картинки"))
}

fn text_width(font: &FontVec, scale: PxScale, text: &str) -> f32 {
    let scaled = font.as_scaled(scale);
    text.chars()
        .map(|c| scaled.h_advance(font.glyph_id(c)))
        .sum()
}

/// Обрезает текст многоточием, если он не помещается в ширину.
fn elide(font: &FontVec, scale: PxScale, text: &str, max_w: f32) -> String {
    if text_width(font, scale, text) <= max_w {
        return text.to_string();
    }

    let mut chars: Vec<char> = text.chars().collect();
    while !chars.is_empty() {
        let candidate: String = chars.iter().collect();
        if text_width(font, scale, &format!("{}…", candidate)) <= max_w {
            break;
        }
        chars.pop();
    }

    format!("{}…", chars.iter().collect::<String>())
}

/// Переносит текст по словам в несколько строк заданной ширины.
fn wrap_text(font: &FontVec, scale: PxScale, text: &str, max_w: f32, max_lines: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();

    for word in text.split_whitespace() {
        let candidate = if current.is_empty() {
            word.to_string()
        } else {
            format!("{} {}", current, word)
        };

        if text_width(font, scale, &candidate) <= max_w {
            current = candidate;
            continue;
        }

        if !current.is_empty() {
            lines.push(std::mem::take(&mut current));
        }

        // Слово длиннее всей колонки — режем его по символам.
        let mut rest = word;
        while text_width(font, scale, rest) > max_w {
            let scaled = font.as_scaled(scale);
            let mut take = 0;
            let mut acc = 0.0;
            for ch in rest.chars() {
                let w = scaled.h_advance(font.glyph_id(ch));
                if acc + w > max_w && take > 0 {
                    break;
                }
                acc += w;
                take += 1;
            }
            if take == 0 {
                take = 1;
            }

            let head: String = rest.chars().take(take).collect();
            let head_len = head.len();
            lines.push(head);
            rest = &rest[head_len..];
        }
        current = rest.to_string();
    }

    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }

    if lines.len() > max_lines {
        lines.truncate(max_lines);
        if let Some(last) = lines.last_mut() {
            last.push('…');
        }
    }

    lines
}

/// Буквенное имя колонки Excel: 1 -> A, 27 -> AA.
fn col_letter(mut n: i64) -> String {
    let mut letters = Vec::new();
    while n > 0 {
        let rem = ((n - 1) % 26) as u8;
        letters.push((b'A' + rem) as char);
        n = (n - 1) / 26;
    }
    letters.iter().rev().collect()
}

fn px(v: f32) -> i32 {
    v.round() as i32
}

/// Рисует таблицу: шапка + одна строка данных.
/// Чистая функция без базы и буфера — удобно проверять тестом.
pub fn render_table(
    book: &str,
    sheet: &str,
    row_num: i64,
    path: &str,
    header: &[(i64, String)],
    data: &[(i64, String)],
    matched_col: i64,
    dark: bool,
) -> anyhow::Result<RgbaImage> {
    let c = colors(dark);
    let font = load_font(false)?;
    let font_bold = load_font(true)?;

    let title_scale = PxScale::from(TITLE_SIZE);
    let meta_scale = PxScale::from(META_SIZE);
    let cell_scale = PxScale::from(CELL_SIZE);

    let data_map: BTreeMap<i64, String> = data.iter().cloned().collect();
    let header_map: BTreeMap<i64, String> = header.iter().cloned().collect();

    let max_col = *data_map.keys().max().unwrap_or(&1);
    let capped = max_col > MAX_COLS as i64;
    let last_col = max_col.min(MAX_COLS as i64);
    let cols: Vec<i64> = (1..=last_col).collect();

    let header_texts: Vec<String> = cols
        .iter()
        .map(|col| {
            header_map
                .get(col)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| col_letter(*col))
        })
        .collect();
    let data_texts: Vec<String> = cols
        .iter()
        .map(|col| data_map.get(col).cloned().unwrap_or_default())
        .collect();

    // Ширина каждой колонки — по самому длинному тексту, с ограничениями.
    let mut widths: Vec<f32> = (0..cols.len())
        .map(|i| {
            let hw = text_width(&font_bold, cell_scale, &header_texts[i]);
            let dw = text_width(&font, cell_scale, &data_texts[i]);
            (hw.max(dw) + 2.0 * PAD_X).clamp(COL_MIN, COL_MAX)
        })
        .collect();

    let total: f32 = widths.iter().sum();
    if total > TABLE_MAX_W {
        let excess = total - TABLE_MAX_W;
        let shrinkable: f32 = widths.iter().map(|w| w - COL_MIN).sum();
        if shrinkable > 0.0 {
            let k = (excess / shrinkable).min(1.0);
            for w in &mut widths {
                *w -= (*w - COL_MIN) * k;
            }
        }
    }
    let table_w: f32 = widths.iter().sum();

    let header_lines: Vec<Vec<String>> = header_texts
        .iter()
        .enumerate()
        .map(|(i, t)| wrap_text(&font_bold, cell_scale, t, widths[i] - 2.0 * PAD_X, 3))
        .collect();
    let data_lines: Vec<Vec<String>> = data_texts
        .iter()
        .enumerate()
        .map(|(i, t)| wrap_text(&font, cell_scale, t, widths[i] - 2.0 * PAD_X, MAX_LINES))
        .collect();

    let header_h = header_lines.iter().map(|l| l.len()).max().unwrap_or(1) as f32 * LINE_H
        + 2.0 * PAD_Y;
    let data_h = data_lines.iter().map(|l| l.len()).max().unwrap_or(1) as f32 * LINE_H
        + 2.0 * PAD_Y;

    let title = format!("{} · лист «{}» · строка {}", book, sheet, row_num);
    let footer = format!(
        "Поиск по книгам Excel · {}",
        chrono::Local::now().format("%d.%m.%Y %H:%M")
    );
    let note = if capped {
        Some(format!("Показаны первые {} колонок из {}", MAX_COLS, max_col))
    } else {
        None
    };

    let title_h = 44.0;
    let meta_h = 32.0;
    let gap = 16.0;
    let footer_gap = 20.0;
    let footer_h = 30.0;
    let note_h = if note.is_some() { 28.0 } else { 0.0 };

    let img_w = (table_w + 2.0 * MARGIN).ceil() as u32;
    let img_h = (2.0 * MARGIN + title_h + meta_h + gap + header_h + data_h
        + footer_gap + footer_h + note_h)
        .ceil() as u32;

    let mut img = RgbaImage::from_pixel(img_w, img_h, c.card);

    // Рамка картинки.
    let border = 2;
    draw_filled_rect_mut(&mut img, Rect::at(0, 0).of_size(img_w, border), c.border);
    draw_filled_rect_mut(&mut img, Rect::at(0, (img_h - border) as i32).of_size(img_w, border), c.border);
    draw_filled_rect_mut(&mut img, Rect::at(0, 0).of_size(border, img_h), c.border);
    draw_filled_rect_mut(&mut img, Rect::at((img_w - border) as i32, 0).of_size(border, img_h), c.border);

    // Заголовок и путь к файлу.
    let title = elide(&font_bold, title_scale, &title, table_w);
    draw_text_mut(&mut img, c.text, px(MARGIN), px(MARGIN), title_scale, &font_bold, &title);

    let meta = elide(&font, meta_scale, path, table_w);
    draw_text_mut(&mut img, c.sub, px(MARGIN), px(MARGIN + title_h), meta_scale, &font, &meta);

    let tx = MARGIN;
    let ty = MARGIN + title_h + meta_h + gap;

    // Фон шапки.
    draw_filled_rect_mut(&mut img, Rect::at(px(tx), px(ty)).of_size(table_w.ceil() as u32, header_h.ceil() as u32), c.header_bg);

    // Подсветка найденной ячейки.
    if let Some(pos) = cols.iter().position(|col| *col == matched_col) {
        let cx = tx + widths[..pos].iter().sum::<f32>();
        draw_filled_rect_mut(&mut img, Rect::at(px(cx), px(ty + header_h)).of_size(widths[pos].ceil() as u32, data_h.ceil() as u32), c.highlight);
    }

    // Текст шапки и строки.
    let mut x = tx;
    for (i, lines) in header_lines.iter().enumerate() {
        let block_h = lines.len() as f32 * LINE_H;
        let mut y = ty + (header_h - block_h) / 2.0;
        for line in lines {
            draw_text_mut(&mut img, c.text, px(x + PAD_X), px(y), cell_scale, &font_bold, line);
            y += LINE_H;
        }
        x += widths[i];
    }

    let mut x = tx;
    for (i, lines) in data_lines.iter().enumerate() {
        let block_h = lines.len() as f32 * LINE_H;
        let mut y = ty + header_h + (data_h - block_h) / 2.0;
        for line in lines {
            draw_text_mut(&mut img, c.text, px(x + PAD_X), px(y), cell_scale, &font, line);
            y += LINE_H;
        }
        x += widths[i];
    }

    // Сетка таблицы.
    let table_h = header_h + data_h;
    let line = 2;
    draw_filled_rect_mut(&mut img, Rect::at(px(tx), px(ty)).of_size(table_w.ceil() as u32, line), c.grid);
    draw_filled_rect_mut(&mut img, Rect::at(px(tx), px(ty + header_h)).of_size(table_w.ceil() as u32, line), c.grid);
    draw_filled_rect_mut(&mut img, Rect::at(px(tx), px(ty + table_h)).of_size(table_w.ceil() as u32, line), c.grid);
    draw_filled_rect_mut(&mut img, Rect::at(px(tx), px(ty)).of_size(line, table_h.ceil() as u32), c.grid);

    let mut x = tx;
    for w in &widths {
        x += w;
        draw_filled_rect_mut(&mut img, Rect::at(px(x), px(ty)).of_size(line, table_h.ceil() as u32), c.grid);
    }

    // Подпись внизу.
    let footer_y = ty + table_h + footer_gap;
    draw_text_mut(&mut img, c.sub, px(MARGIN), px(footer_y), meta_scale, &font, &footer);
    if let Some(note) = note {
        draw_text_mut(&mut img, c.sub, px(MARGIN), px(footer_y + footer_h), meta_scale, &font, &note);
    }

    Ok(img)
}

/// Готовит картинку найденной строки и кладёт её в буфер обмена Windows.
pub fn copy_row_to_clipboard(item: &FoundCell, dark: bool) -> anyhow::Result<()> {
    let data = db::row_texts(&item.book_path, &item.sheet, item.row_num)?;
    if data.is_empty() {
        return Err(anyhow!(
            "Строка не найдена в кэше. Обновите книги и повторите поиск."
        ));
    }

    // Шапка — первая строка листа. Если нашли саму первую строку, шапки нет.
    let header = if item.row_num > 1 {
        db::row_texts(&item.book_path, &item.sheet, 1)?
    } else {
        Vec::new()
    };

    let img = render_table(
        &item.book_name,
        &item.sheet,
        item.row_num,
        &item.book_path,
        &header,
        &data,
        item.col_num,
        dark,
    )?;

    let (w, h) = img.dimensions();
    let mut clipboard = Clipboard::new().context("Не удалось открыть буфер обмена")?;
    clipboard
        .set_image(ImageData {
            width: w as usize,
            height: h as usize,
            bytes: Cow::Owned(img.into_raw()),
        })
        .context("Не удалось записать картинку в буфер обмена")?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_letters() {
        assert_eq!(col_letter(1), "A");
        assert_eq!(col_letter(26), "Z");
        assert_eq!(col_letter(27), "AA");
        assert_eq!(col_letter(702), "ZZ");
        assert_eq!(col_letter(703), "AAA");
    }

    // Рисует примеры картинок в target/, чтобы их можно было посмотреть глазами.
    #[test]
    fn sample_images() {
        let header = vec![
            (1, "№".to_string()),
            (2, "Наименование".to_string()),
            (3, "Серийный номер".to_string()),
            (4, "Статус".to_string()),
            (5, "Примечание".to_string()),
        ];
        let data = vec![
            (1, "1586".to_string()),
            (2, "ВПТГ модуль питания основной".to_string()),
            (3, "SN-2026-000123".to_string()),
            (4, "В работе".to_string()),
            (5, "Проверен 12.12.2026, замечаний нет, установлен в шкаф №3".to_string()),
        ];

        let light = render_table(
            "Текущая",
            "Сводка",
            42,
            "C:/СВОДКА/СВОДКА 1586 ВПТГ.xlsm",
            &header,
            &data,
            3,
            false,
        )
        .unwrap();
        light.save("target/sample-row-light.png").unwrap();

        let dark = render_table(
            "Текущая",
            "Сводка",
            42,
            "C:/СВОДКА/СВОДКА 1586 ВПТГ.xlsm",
            &header,
            &data,
            3,
            true,
        )
        .unwrap();
        dark.save("target/sample-row-dark.png").unwrap();
    }
}