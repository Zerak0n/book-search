fn main() {
    // Компилируем Slint-интерфейс в стиле Fluent (Windows 11/12).
    // Если файлы ui/*.slint содержат ошибку, сборка остановится и покажет её.
    let config = slint_build::CompilerConfiguration::new().with_style("fluent".to_string());
    slint_build::compile_with_config("ui/main_window.slint", config)
        .expect("Не удалось скомпилировать интерфейс: ui/main_window.slint");

    // Ниже подключаем иконку для Windows, если файл существует.
    // Сейчас иконка не обязательна.
    #[cfg(windows)]
    {
        let icon_path = std::path::Path::new("assets/app.ico");

        if icon_path.exists() {
            let mut res = winres::WindowsResource::new();
            res.set_icon(icon_path.to_str().expect("Некорректный путь к иконке"));
            res.compile().expect("Не удалось встроить иконку приложения");
        }
    }
}