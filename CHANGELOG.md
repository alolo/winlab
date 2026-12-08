# TaSQ — история изменений / Changelog

## Русская версия

### 0.9.1 Preview — текущая ветка разработки

**Аудиодвижки и воспроизведение**

- Добавлен выбор между Legacy (Rodio) и Sparse Runtime.
- Настройка движка хранится отдельно для приложения и каждого проекта; при повторном открытии проект восстанавливает собственный выбор.
- Sparse Runtime подключён к Windows ASIO и использует отдельный многоканальный путь воспроизведения.
- Добавлены согласованный запуск групп Cue, управление жизненным циклом аудиоресурсов и более безопасное завершение Audio Worker.

**Устойчивость и работа с устройствами**

- Обновление списка аудиоустройств переведено на событийную модель с резервным периодическим обновлением.
- Добавлена индикация проблем работающего аудиоустройства и адресное восстановление ASIO endpoint.
- Улучшена обработка потери устройства, повторного подключения и завершения приложения во время воспроизведения.

**Интерфейс и обслуживание кода**

- Улучшено выравнивание панели создания Cue.
- Устранены предупреждения компилятора и статического анализа, удалены неиспользуемые прямые зависимости.

### 0.9.0

Предыдущая базовая версия проекта. Подробный перечень изменений этой версии в текущей истории не приводится.

---

## English version

### 0.9.1 Preview — current development branch

**Playback engines and audio playback**

- Added a choice between Legacy (Rodio) and Sparse Runtime.
- The engine preference is stored separately for the application and each project; a project restores its own selection when reopened.
- Integrated Sparse Runtime with Windows ASIO using a dedicated multichannel playback path.
- Added coordinated Cue-group launching, audio-resource lifecycle management, and safer Audio Worker shutdown.

**Reliability and device handling**

- Audio-device list updates now use an event-driven model with a periodic fallback refresh.
- Added runtime audio-device issue indicators and targeted ASIO endpoint recovery.
- Improved handling of device loss, reconnection, and application shutdown during playback.

**Interface and code maintenance**

- Improved alignment of the Cue creation toolbar.
- Addressed compiler and static-analysis warnings and removed unused direct dependencies.

### 0.9.0

The previous baseline version of the project. A detailed change list for this version is not included in the current history.
