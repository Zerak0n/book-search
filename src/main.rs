#![deny(unsafe_code)]

mod config;
mod db;
mod excel_open; 
mod indexer;
mod result_image;
mod search;

use slint::Model;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

slint::include_modules!();

/// Человеческое описание состояния книги для окна обновления.
fn book_info_text(info: Option<&db::BookInfo>) -> String {
    match info {
        None => "Ещё не сканировалась.".to_string(),
        Some(i) => match i.status.as_str() {
            "ok" => format!(
                "В кэше. Обновлено: {}",
                i.updated_at.as_deref().unwrap_or("—")
            ),
            "missing" => "Файл не найден. Проверьте путь в config.toml.".to_string(),
            "error" => format!(
                "Ошибка: {}",
                i.error_message.as_deref().unwrap_or("неизвестно")
            ),
            "indexing" => "Обновляется…".to_string(),
            _ => "Ещё не сканировалась.".to_string(),
        },
    }
}

/// Список книг для окна обновления: имена и пути из config.toml,
/// состояние — из базы кэша.
fn build_books_model(config: &Option<config::AppConfig>) -> Vec<BookEntry> {
    let Some(cfg) = config else {
        return Vec::new();
    };

    let infos = db::book_infos().unwrap_or_default();

    cfg.books
        .iter()
        .map(|b| {
            let info = infos.iter().find(|i| i.path == b.path);
            BookEntry {
                name: b.name.clone().into(),
                path: b.path.clone().into(),
                selected: true,
                info: book_info_text(info).into(),
            }
        })
        .collect()
}

/// Обновляет список книг в окне, сохраняя отметки пользователя.
fn update_books_model(win: &RefreshWindow, config: &Option<config::AppConfig>) {
    let current = win.get_books();
    let mut model = build_books_model(config);

    if current.row_count() > 0 {
        let selected: Vec<String> = current
            .iter()
            .filter(|b| b.selected)
            .map(|b| b.name.to_string())
            .collect();
        for b in &mut model {
            b.selected = selected.iter().any(|n| n == b.name.as_str());
        }
    }

    win.set_books(Rc::new(slint::VecModel::from(model)).into());
}

/// Запускает обновление кэша в отдельном потоке.
/// Общий движок для кнопок «Обновить всё» и «Обновить выбранные».
fn start_refresh(
    refresh_weak: slint::Weak<RefreshWindow>,
    main_weak: slint::Weak<MainWindow>,
    config: Option<config::AppConfig>,
    selected_only: bool,
    busy: Arc<AtomicBool>,
    store: Arc<Mutex<Vec<search::FoundCell>>>,
) {
    if busy.swap(true, Ordering::SeqCst) {
        if let Some(win) = refresh_weak.upgrade() {
            win.set_status_text("Обновление уже выполняется. Подождите…".into());
        }
        return;
    }

    let selected_names: Vec<String> = if selected_only {
        match refresh_weak.upgrade() {
            Some(win) => win
                .get_books()
                .iter()
                .filter(|b| b.selected)
                .map(|b| b.name.to_string())
                .collect(),
            None => Vec::new(),
        }
    } else {
        Vec::new()
    };

    if selected_only && selected_names.is_empty() {
        busy.store(false, Ordering::SeqCst);
        if let Some(win) = refresh_weak.upgrade() {
            win.set_status_text("Не выбрана ни одна книга. Отметьте книги галочками.".into());
        }
        return;
    }

    if let Some(win) = refresh_weak.upgrade() {
        win.set_is_busy(true);
        win.set_status_text("Начинаю обновление кэша…".into());
    }
    if let Some(app) = main_weak.upgrade() {
        app.set_is_busy(true);
        app.set_status_text("Идёт обновление кэша…".into());
    }

    let config_for_model = config.clone();

    std::thread::spawn(move || {
        let status_weak = refresh_weak.clone();
        let on_status = move |message: String| {
            let weak = status_weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(win) = weak.upgrade() {
                    win.set_status_text(message.into());
                }
            });
        };

        let result = match config {
            Some(cfg) => {
                if selected_only {
                    indexer::refresh_selected(cfg, &selected_names, on_status)
                } else {
                    indexer::refresh_all(cfg, on_status)
                }
            }
            None => Err(anyhow::anyhow!("Не удалось загрузить config.toml")),
        };

        let _ = slint::invoke_from_event_loop(move || {
            if let Some(win) = refresh_weak.upgrade() {
                win.set_is_busy(false);
                update_books_model(&win, &config_for_model);
                match &result {
                    Ok(summary) => win.set_status_text(summary.message.clone().into()),
                    Err(e) => win.set_status_text(format!("Ошибка: {}", e).into()),
                }
            }

            if let Some(app) = main_weak.upgrade() {
                app.set_is_busy(false);

                // После обновления кэша старые результаты поиска неактуальны.
                if let Ok(mut s) = store.lock() {
                    s.clear();
                }
                let empty: Vec<SearchResult> = Vec::new();
                app.set_results(Rc::new(slint::VecModel::from(empty)).into());
                app.set_results_count(0);
                app.set_selected_row(-1);
                app.set_copied_row(-1);

                match &result {
                    Ok(summary) => {
                        app.set_status_text(summary.message.clone().into());
                        app.set_footer_text(
                            format!(
                                "Всего записей в индексе: {} | Книг в кэше: {} | Последний поиск: -",
                                summary.cells, summary.books
                            )
                            .into(),
                        );
                    }
                    Err(e) => {
                        app.set_status_text(format!("Ошибка обновления кэша: {}", e).into());
                    }
                }
            }

            busy.store(false, Ordering::SeqCst);
        });
    });
}

fn main() {
    let app = MainWindow::new().expect("Не удалось создать окно");
    let app_weak = app.as_weak();

    let mut startup_status = String::new();

    // Загружаем конфигурацию один раз при старте.
    let config_opt = match config::AppConfig::load() {
        Ok(cfg) => {
            startup_status.push_str(&format!(
                "Конфиг загружен: найдено книг: {}.",
                cfg.books.len()
            ));
            Some(cfg)
        }
        Err(e) => {
            startup_status.push_str(&format!("Ошибка конфигурации: {}", e));
            None
        }
    };

    // Открываем базу данных и показываем количество записей.
    match db::open() {
        Ok(conn) => match db::counts(&conn) {
            Ok(counts) => {
                startup_status.push_str(&format!(
                    " База данных готова. Книг в кэше: {}, ячеек в индексе: {}.",
                    counts.books, counts.cells
                ));

                let footer = format!(
                    "Всего записей в индексе: {} | Книг в кэше: {} | Последний поиск: -",
                    counts.cells, counts.books
                );

                app.set_footer_text(footer.into());
            }
            Err(e) => {
                startup_status.push_str(&format!(" Ошибка чтения базы данных: {}", e));
            }
        },
        Err(e) => {
            startup_status.push_str(&format!(" Ошибка базы данных: {}", e));
        }
    }

    app.set_status_text(startup_status.into());

    // Флаги занятости.
    let refresh_busy = Arc::new(AtomicBool::new(false));
    let search_busy = Arc::new(AtomicBool::new(false));

    // Последние результаты поиска: по ним работаем при клике и копировании.
    let results_store = Arc::new(Mutex::new(Vec::<search::FoundCell>::new()));

    // --------------------------------------------------------
    // Окно обновления книг создаётся при первом открытии.
    // --------------------------------------------------------
    let refresh_holder: Rc<RefCell<Option<RefreshWindow>>> = Rc::new(RefCell::new(None));

    let open_weak = app_weak.clone();
    let open_config = config_opt.clone();
    let open_busy = refresh_busy.clone();
    let open_store = results_store.clone();
    let open_holder = refresh_holder.clone();

    app.on_open_refresh_clicked(move || {
        let mut holder = open_holder.borrow_mut();

        if holder.is_none() {
            let win = RefreshWindow::new().expect("Не удалось создать окно обновления");
            let win_weak = win.as_weak();

            let close_weak = win_weak.clone();
            win.on_close_clicked(move || {
                if let Some(w) = close_weak.upgrade() {
                    let _ = w.hide();
                }
            });

            let all_refresh_weak = win_weak.clone();
            let all_main_weak = open_weak.clone();
            let all_config = open_config.clone();
            let all_busy = open_busy.clone();
            let all_store = open_store.clone();
            win.on_refresh_all_clicked(move || {
                start_refresh(
                    all_refresh_weak.clone(),
                    all_main_weak.clone(),
                    all_config.clone(),
                    false,
                    all_busy.clone(),
                    all_store.clone(),
                );
            });

            let sel_refresh_weak = win_weak.clone();
            let sel_main_weak = open_weak.clone();
            let sel_config = open_config.clone();
            let sel_busy = open_busy.clone();
            let sel_store = open_store.clone();
            win.on_refresh_selected_clicked(move || {
                start_refresh(
                    sel_refresh_weak.clone(),
                    sel_main_weak.clone(),
                    sel_config.clone(),
                    true,
                    sel_busy.clone(),
                    sel_store.clone(),
                );
            });

            *holder = Some(win);
        }

        if let Some(win) = holder.as_ref() {
            update_books_model(win, &open_config);
            let _ = win.show();
        }
    });

    // --------------------------------------------------------
    // Обработчик кнопки "Найти"
    // --------------------------------------------------------
    let search_weak = app_weak.clone();
    let search_config = config_opt.clone();
    let search_busy_flag = search_busy.clone();
    let search_store = results_store.clone();

    app.on_search_clicked(move |query: slint::SharedString| {
        if search_busy_flag.swap(true, Ordering::SeqCst) {
            if let Some(app) = search_weak.upgrade() {
                app.set_status_text("Поиск уже выполняется. Подождите...".into());
            }
            return;
        }

        let query = query.to_string();

        if query.trim().is_empty() {
            if let Some(app) = search_weak.upgrade() {
                app.set_status_text("Введите текст для поиска.".into());
            }

            search_busy_flag.store(false, Ordering::SeqCst);
            return;
        }

        let limit = search_config
            .as_ref()
            .map(|cfg| cfg.search_limit.max(1))
            .unwrap_or(200);

        if let Some(app) = search_weak.upgrade() {
            app.set_is_busy(true);
            app.set_status_text(format!("Ищу: \"{}\"...", query).into());
            app.set_selected_row(-1);
            app.set_copied_row(-1);
        }

        let thread_weak = search_weak.clone();
        let thread_busy = search_busy_flag.clone();
        let thread_store = search_store.clone();

        std::thread::spawn(move || {
            let found = search::search(&query, limit);

            let counts = db::open().and_then(|conn| db::counts(&conn));

            let now = chrono::Local::now().format("%H:%M:%S").to_string();

            let query_lower = query.trim().to_lowercase();

            let _ = slint::invoke_from_event_loop(move || {
                if let Some(app) = thread_weak.upgrade() {
                    app.set_is_busy(false);

                    match found {
                        Ok(found_rows) => {
                            let count = found_rows.len() as i32;

                            if let Ok(mut store) = thread_store.lock() {
                                *store = found_rows.clone();
                            }

                            let sl_results: Vec<SearchResult> = found_rows
                                .iter()
                                .map(|item| SearchResult {
                                    file: item.book_name.clone().into(),
                                    file_path: item.book_path.clone().into(), 
                                    sheet: item.sheet.clone().into(),
                                    row_number: item.row_num.to_string().into(),
                                    fragment: search::make_fragment(&item.text, &query_lower).into(),
                                 })
                                .collect();

                            let model = Rc::new(slint::VecModel::from(sl_results));
                            app.set_results(model.into());
                            app.set_results_count(count);

                            let status = if found_rows.len() as u32 >= limit {
                                format!(
                                    "Найдено совпадений: {} (показаны первые {}).",
                                    found_rows.len(),
                                    limit
                                )
                            } else {
                                format!("Найдено совпадений: {}.", found_rows.len())
                            };

                            app.set_status_text(status.into());

                            let (cells, books) = match counts {
                                Ok(c) => (c.cells, c.books),
                                Err(_) => (0, 0),
                            };

                            let footer = format!(
                                "Всего записей в индексе: {} | Книг в кэше: {} | Последний поиск: {}",
                                cells, books, now
                            );

                            app.set_footer_text(footer.into());
                        }
                        Err(e) => {
                            app.set_status_text(format!("Ошибка поиска: {}", e).into());
                        }
                    }
                }
            });

            thread_busy.store(false, Ordering::SeqCst);
        });
    });

    // --------------------------------------------------------
    // Клик по строке результата — показываем подсказку в статусе.
    // --------------------------------------------------------
    let click_weak = app_weak.clone();
    let click_store = results_store.clone();

    app.on_result_clicked(move |index: i32| {
        if index < 0 {
            return;
        }

        if let Ok(store) = click_store.lock() {
            if let Some(item) = store.get(index as usize) {
                if let Some(app) = click_weak.upgrade() {
                    app.set_status_text(
                        format!(
                            "Выбрано: {} / лист '{}' / строка {}. Кнопка справа скопирует картинку строки в буфер обмена.",
                            item.book_name,
                            item.sheet,
                            item.row_num
                        )
                        .into(),
                    );
                }
            }
        }
    });

    // --------------------------------------------------------
    // Кнопка-иконка: картинка всей строки сразу в буфер обмена.
    // Excel-файл не открывается — данные берутся из кэша.
    // --------------------------------------------------------
    let copy_weak = app_weak.clone();
    let copy_store = results_store.clone();

    app.on_copy_result_clicked(move |index: i32| {
        if index < 0 {
            return;
        }

        let item = match copy_store.lock() {
            Ok(store) => store.get(index as usize).cloned(),
            Err(_) => None,
        };
        let Some(item) = item else {
            return;
        };

        let dark = copy_weak
            .upgrade()
            .map(|app| app.get_dark_mode())
            .unwrap_or(false);

        if let Some(app) = copy_weak.upgrade() {
            app.set_status_text("Готовлю картинку строки…".into());
        }

        let thread_weak = copy_weak.clone();

        std::thread::spawn(move || {
            let result = result_image::copy_row_to_clipboard(&item, dark);

            let _ = slint::invoke_from_event_loop(move || {
                if let Some(app) = thread_weak.upgrade() {
                    match result {
                        Ok(()) => {
                            app.set_status_text(
                                "Картинка строки скопирована в буфер обмена. Вставьте её через Ctrl+V.".into(),
                            );
                            app.set_copied_row(index);

                            // Через пару секунд галочка снова станет значком копии.
                            let reset_weak = thread_weak.clone();
                            slint::Timer::single_shot(
                                std::time::Duration::from_millis(2000),
                                move || {
                                    if let Some(app) = reset_weak.upgrade() {
                                        app.set_copied_row(-1);
                                    }
                                },
                            );
                        }
                        Err(e) => {
                            app.set_status_text(
                                format!("Не удалось скопировать картинку: {}", e).into(),
                            );
                        }
                    }
                }
            });
        });
    });
// --------------------------------------------------------
// Кнопка «Открыть файл» — запускаем Excel и подсвечиваем строку.
// --------------------------------------------------------
let open_weak = app_weak.clone();
let open_store = results_store.clone();

app.on_open_file_clicked(move |index: i32| {
    if index < 0 {
           return;
    }

    let item = match open_store.lock() {
        Ok(store) => store.get(index as usize).cloned(),
        Err(_) => None,
    };

    let Some(item) = item else {
        return;
    };

    let path = std::path::Path::new(&item.book_path);

    if let Err(e) = excel_open::open_and_highlight(path, &item.sheet, item.row_num as u32) {
        if let Some(app) = open_weak.upgrade() {
            app.set_status_text(format!("Не удалось открыть файл: {e}").into());
        }
    }
});
    app.run().expect("Не удалось запустить окно");
}