use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};

// Описываем одну книгу из конфига (имя и путь)
#[derive(Debug, Deserialize, Clone)]
pub struct BookConfig {
    pub name: String,
    pub path: String,
}

// Описываем весь конфиг целиком
#[derive(Debug, Deserialize, Clone)]
pub struct AppConfig {
    #[serde(default = "default_search_limit")]
    pub search_limit: u32,
    pub books: Vec<BookConfig>,
}

// Функция, которая возвращает 200, если лимит в конфиге не указан
fn default_search_limit() -> u32 {
    200
}

impl AppConfig {
    /// Главная функция: пытается найти и прочитать файл config.toml
    pub fn load() -> anyhow::Result<Self> {
        let config_path = find_config_path()
            .ok_or_else(|| anyhow::anyhow!("Файл config.toml не найден! Убедитесь, что он лежит рядом с программой."))?;
        
        // Читаем текст из файла
        let content = fs::read_to_string(config_path)?;
        // Превращаем текст в наши структуры Rust
        let config: AppConfig = toml::from_str(&content)?;
        
        Ok(config)
    }
}

/// Умный поиск файла config.toml.
/// Ищет его в двух местах:
/// 1. В текущей папке (так работает при разработке через cargo run).
/// 2. В папке, где лежит сама программа .exe (так будет работать, когда мы её выпустим).
fn find_config_path() -> Option<PathBuf> {
    let local_path = Path::new("config.toml");
    if local_path.exists() {
        return Some(local_path.to_path_buf());
    }
    
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(parent) = exe_path.parent() {
            let exe_dir_path = parent.join("config.toml");
            if exe_dir_path.exists() {
                return Some(exe_dir_path);
            }
        }
    }
    
    None
}