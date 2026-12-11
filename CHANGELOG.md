# TaSQ — история изменений / Changelog

## Русская версия

### 0.9.2 Preview

**Аудиодвижки и многоканальное воспроизведение**

- Добавлен Sparse Runtime — второй рабочий аудиодвижок для Windows ASIO с отдельным путём многоканального PCM-воспроизведения.
- Добавлен выбор Legacy (Rodio) или Sparse Runtime. Настройка движка хранится отдельно для приложения и каждого проекта; при повторном открытии проект восстанавливает собственный выбор.
- Добавлен индивидуальный выбор выходного устройства для Audio Cue в I/O Routing. Cue с Global default следуют настройке приложения, а Cue с закреплённым endpoint продолжают работать через собственный поток при смене глобального устройства.
- Улучшены согласованный запуск нескольких Cue, управление аудиоресурсами при повторном запуске и завершение Audio Worker.
- Добавлено редактирование Playback Fade In / Fade Out и выбранной кривой во время воспроизведения. Gain пересчитывается по текущей позиции воспроизведения и актуальной границе Cue / прохода Loop; Legacy и Sparse используют общий механизм вычисления.

**Устойчивость и работа с устройствами**

- Обновление списка аудиоустройств переведено на событийную модель с резервным периодическим сканированием.
- Добавлены индикация проблем активного endpoint и адресное восстановление ASIO-устройств в проверенных конфигурациях.
- Улучшена обработка потери и повторного подключения устройств, а также завершения приложения во время воспроизведения.

**Управление и интерфейс**

- Улучшены навигация по Cue List и перетаскивание Cue и групп.
- Добавлены изменение ширины столбцов и размера панели Inspector с сохранением выбранных размеров.
- Улучшена работа окна Settings: адаптивная прокрутка и блокировка взаимодействия с основным окном, пока настройки открыты.
- Уменьшена задержка обработки входящих MIDI-команд за счёт своевременного обновления интерфейса.

**Обслуживание кода**

- Устранены предупреждения компилятора и статического анализа.
- Удалены неиспользуемые прямые зависимости.

### 0.9.1 Preview

Предварительная версия с основными функциями управления Audio Cue и группами, режимами Normal / Playlist / All Cues / Timeline, одновременным воспроизведением, Loop, Pause / Resume, StopFade, Volume и Time/Pitch Automation, маршрутизацией аудиовыходов, Master Volume, Cue Trim, а также MIDI Output и OSC Output.

### 0.9.0

Предыдущая базовая версия проекта. Подробный перечень изменений этой версии в текущей истории не приводится.

---

## English version

### 0.9.2 Preview

**Playback engines and multichannel audio**

- Added Sparse Runtime as a second production playback engine for Windows ASIO, with a dedicated multichannel PCM playback path.
- Added the Legacy (Rodio) / Sparse Runtime selector. The engine preference is stored separately for the application and each project; a project restores its own selection when reopened.
- Added per-Cue output-device selection in I/O Routing. Cues using Global default follow the application setting, while Cues pinned to an endpoint keep using their own stream when the global device changes.
- Improved coordinated Cue launching, audio-resource handling during repeated starts, and Audio Worker shutdown.
- Added live editing of Playback Fade In / Fade Out and the selected fade curve. Gain is recalculated from the current playback position and the active Cue / Loop-pass boundary; Legacy and Sparse use the same evaluation path.

**Reliability and device handling**

- Audio-device list updates now use an event-driven model with a periodic fallback scan.
- Added active-endpoint issue indicators and targeted ASIO-device recovery in selected configurations.
- Improved handling of device loss, reconnection, and application shutdown during playback.

**Controls and interface**

- Improved Cue List navigation and drag-and-drop operations for Cues and groups.
- Added resizable Cue List columns and Inspector panel sizing, with the selected sizes saved between launches.
- Improved the Settings window with adaptive scrolling and blocking of interaction with the main window while Settings is open.
- Reduced incoming MIDI command handling latency by requesting timely interface updates.

**Code maintenance**

- Addressed compiler and static-analysis warnings.
- Removed unused direct dependencies.

### 0.9.1 Preview

The Preview release introduced the core Audio Cue and group workflow, Normal / Playlist / All Cues / Timeline modes, simultaneous playback, Loop, Pause / Resume, StopFade, Volume and Time/Pitch Automation, audio routing, Master Volume, Cue Trim, MIDI Output, and OSC Output.

### 0.9.0

The previous baseline version of the project. A detailed change list for this version is not included in the current history.
