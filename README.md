# TaSQ — Theatre Show Cue

## Русская версия

**TaSQ** — программа для управления аудио- и управляющими событиями во время театральных, концертных и других live-мероприятий.

- **Версия:** `0.9.3 Beta`
- **Платформа:** Windows x64
- **Статус:** основная функциональность реализована. Beta-сборка проверена на ограниченном наборе аудиоинтерфейсов и драйверов; совместимость со всеми аппаратными конфигурациями не гарантируется.

### Основные возможности

- Создание и управление Audio Cue, группами и последовательностями воспроизведения.
- Режимы Normal, Playlist, All Cues и Timeline; Auto-Continue и Auto-Follow.
- Одновременное воспроизведение нескольких Audio Cue, Loop, Pause / Resume, Stop и StopFade.
- Master Volume, Cue Trim, маршрутизация, Speed / Pitch и Volume Automation.
- Playback Fade In / Fade Out и выбор Fade Curve.
- Визуализация Fade непосредственно на Waveform соответствует выбранной Fade Curve, включая Custom.
- Панель `Insert` для `Audio Cue`, посылы `Send` (для `Audio Cue` и `Group`), логические шины `FX Returns` с вертикальными канальными фейдерами и встроенные многоканальные эффекты `Parametric EQ` (`Ø Polarity`, `RTA` с `Peak Hold`), `Compressor` (Pro-C 2-style), `Limiter` (Pro-L 2-style), `Delay`, `Reverb` (`Decay Rate EQ` и `Post-EQ` со свободным созданием полос) и `Resonance Suppressor` (`soothe3`-style) с естественным доигрыванием хвостов и выравниванием задержки в `Legacy` и `Sparse Runtime`.
- Waveform Seek с сохранением состояния транспорта.
- Runtime-редактирование Fade, Loop, Loop Region, Loop Count и Custom Start / End активной Cue.
- Два аудиодвижка: Legacy (Rodio) и Sparse Runtime.
- MIDI Output и OSC Output.
- Сохранение выбора аудиодвижка отдельно для приложения и каждого проекта.
- Индивидуальный выбор выходного устройства для Audio Cue.
- Событийное обнаружение аудиоустройств, индикация проблем endpoint и восстановление в проверенных конфигурациях.
- MIDI Learn для основных транспортных и навигационных команд.

### Изменения в разработке (после 0.9.3 Beta — Stage 5.6)

- Добавлен нативный N-канальный динамический подавитель резонансов `Resonance Suppressor` (`Soft` / `Hard`, `Depth`, `Sharpness`, `Selectivity`, `Attack` / `Release`, `Quality`: `Low Latency`..`Ultra`, `Oversampling`: `1x / 2x / 4x`, режимы `Linked` / `Mid/Side` / `Per-Ch` с `M/S Balance`, `Delta`, `Trim`, `Mix`, выборочное участие каналов `Ch 1..N`, пресеты, интерактивная EQ-кривая взвешивания с произвольными точками и крайними `HPF`/`LPF`, живой спектр входного сигнала и кривая динамического выреза) для `Cue Insert` и `FX Returns` в `Legacy` и `Sparse Runtime`.
- Добавлена компенсация задержки (PDC): параллельные шины `FX Returns` и прямой сухой тракт выравниваются по задержке на одном endpoint, одновременные запуски в группах компенсируют разную задержку `Cue Insert`, а live-переключение `Quality` / `Oversampling` сохраняет буферы истории без паузы тишины и переиспользует общие FFT-планы.

### Изменения в 0.9.3 Beta относительно 0.9.27 Beta

- Добавлена нижняя панель `Insert` для `Audio Cue` с кнопкой `+`, ровным выравниванием слотов со стрелками `->` и переносом на новую строку при переполнении ширины, чистыми названиями эффектов на карточках (без значений и `[BYPASS]`, состояние видно по кнопке `ON`/`OFF`), быстрой заменой эффекта по ПКМ и обработкой после `Cue Volume` / `Fade` и до `Channel Routing` в `Legacy` и `Sparse Runtime`.
- Добавлены вкладка `Send` (для `Audio Cue` и `Group`, режим `Pre`/`Post`, автоматическое закрытие меню `+ Add Send` после выбора шины) и логические шины `FX Returns` с автоматическим возвратом на аудиоустройство и выходы посылающей `Cue` и отцентрированными вертикальными канальными фейдерами (`I/O Routing` / `Trim`).
- Добавлены многоканальные эффекты `Parametric EQ` (`Ø Polarity`, `Bypass`, произвольное число полос с ограничением `HPF` / `LPF` по краям, защита окна от сквозных кликов, `RTA`-анализатор с полосой `Peak Hold`), `Compressor` (Pro-C 2-style) и `Limiter` (Pro-L 2-style) с рамками секций, крупными точками управления и стабильными компактными окнами.
- Добавлены пространственные N-канальные `Delay` (без изменения размера окна на крайних значениях, с рамками секций) и `Reverb` (`Space`, `Decay Rate EQ` и `Post-EQ` со свободным созданием полос и выбором режима `HPF`/`LoSh`/`Bell`/`HiSh`/`LPF`, `Ducking`, `Auto-Gate`, `Freeze`, выборочным участием каналов и живым `RTA` в `Cue Insert` и `FX Returns`) с естественным доигрыванием хвостов при `EOF`, `Cue End`, `Pause Selected`, `Pause All`, `Stop`, `Fade Out + Stop` и `Stop All` (включая сценарий `Pause All` с последующим `Stop` / `Stop All`) в `Legacy` и `Sparse Runtime`.
- Исправлен `Resume Selected` для поставленных на паузу `Group`, зафиксированы отцентрированные фейдеры (`I/O Routing` / `Trim` / `Send` / `FX Returns`) и `Post`/`Pre` кнопки, а также стабилизированы размеры `Notes` в верхней панели и ширины индикатора `MASTER` (`0%..100%`) в транспортной панели.

### Изменения в 0.9.27 Beta относительно 0.9.26 Beta

- Исправлена отмена ожидающих запусков при `Fade Out` с `Stop target when fade finished`: отменяются `Pre-Wait`, `Post-Wait` и отложенные дочерние события групп (`Normal`, `Playlist`, `All Cues`, `Timeline` и вложенных групп), пока звучащие события продолжают плавно затухать.
- Добавлены корректные `Pause` и `Resume` для `Fade In` / `Fade Out` в `Legacy` и `Sparse Runtime` с заморозкой огибающей и сохранением оставшейся длительности.
- Устранено смешивание логики `Fade In` / `Fade Out` и цепочек `Continue`: Fade управляет громкостью только играющих событий, не блокирует `Auto-Continue` / `Auto-Follow` целевых событий и корректно выполняет собственный режим `Continue`.
- Добавлены корректные `Pause` и `Resume` для ожиданий `Pre-Wait` и `Post-Wait` (в том числе для `Post-Wait` у событий `Fade` с `Auto-Continue`, включая сценарии `Post-Wait` длиннее длительности фейда) с заморозкой обратного отсчёта и продолжением с оставшегося времени.

### Изменения в 0.9.26 Beta относительно 0.9.25 Beta

- Исправлен повторный Waveform Seek назад во время Playing / Paused: после первого Seek новая позиция больше не ограничивается предыдущей точкой Seek.
- Настроенный Cue Start отделён от начальной позиции конкретного запуска. Если Stopped Cue запускается с сохранённой позиции, она не становится новым Cue Start и не меняет нижнюю границу последующих Seek.
- Fade In при запуске с сохранённой позиции и при последующих Seek рассчитывается относительно настроенного Cue Start и фактической позиции исходного файла.
- Fade Out сохраняет прежнее поведение.
- Исправление работает в Legacy и Sparse.

### Изменения в 0.9.25 Beta относительно описания 0.9.2 Preview

- Исправлено live-редактирование Playback Fade In / Fade Out и Fade Curve: после изменения длительности или кривой уровень пересчитывается по текущей позиции воспроизведения и новой огибающей, без неожиданного сброса слышимой громкости. Legacy и Sparse используют общий evaluator.
- Исправлен Waveform Seek во время Playing / Fading и Paused: активная Cue продолжает воспроизведение с новой позиции либо остаётся на паузе. Для Stopped Cue сохраняется позиция следующего запуска; общий Pause All gate не снимается.
- Добавлено runtime-редактирование Loop Enable / Disable, Loop Start, Loop End и Loop Count без остановки активной Cue. При переходе Finite → Finite сохраняется число завершённых проходов; при Infinite → Finite начинается новый отсчёт.
- Добавлено runtime-редактирование Custom Start / End. Перемещение Custom Start не вызывает автоматический Seek и не перематывает playhead назад. Для конечного Loop ранние проходы выполняются до Loop End, а последний может завершиться на Custom End с последующим Fade Out.
- В Inspector добавлена постоянно видимая визуализация Fade Curve для Playback и Fade In / Fade Out events. Встроенные кривые доступны для просмотра; редактирование контрольных точек — только для Custom.
- Визуализация Fade непосредственно на Waveform соответствует выбранной Fade Curve, включая Custom.
- Визуализация Fade располагается справа от настроек при достаточной ширине Inspector и переносится ниже, если места недостаточно.
- Вкладка `Timing & Continue` переименована в `Timing & Triggers`; Time Triggers перенесены в эту вкладку. Event Target / Content занимает прежнее место секции Timing & Continue.
- В режиме Sparse списки аудиоустройств в настройках и при выборе устройства для Cue показывают только ASIO; рядом с выбором отображается подпись `ASIO only`.
- Для событий Play / Stop / Pause / Fade значения `None` и `All Active` разделены. Новое событие без выбранного адресата остаётся с `None` и отмечается красной рамкой и подсказкой; Play с `None` сохраняет статус ошибки. Старое сохранённое значение `None` также остаётся `None`.
- Пауза Cue обозначается жёлтой рамкой и значком паузы слева от значка Cue; жёлтая заливка строки не используется. Рамки состояний событий приведены к толщине 2 px.
- В готовых темах унифицирован цвет рамок полей ввода; пользовательская тема сохраняет настройки владельца. Проверки контрастности охватывают текст и нетекстовые индикаторы по порогам WCAG AA.
- Внутренний padding обычных полей увеличен на 1 px, у Daily Local Time и Pitch / Speed Mode — на 2 px. dB-поля в I/O Routing и Trim центрированы относительно фейдеров с margin 2 px; элементы нижней панели выровнены по вертикали.
- Исправлено предупреждение Rust о неиспользуемом присваивании `dragging_region_marker` в Waveform Editor.

Все остальные функции, описанные для TaSQ 0.9.2 Preview, сохранены и продолжают функционировать. Их состав и ограничения не меняются перечисленными выше обновлениями.

### Аудиодвижки

**Legacy (Rodio)** поддерживает ASIO, WASAPI и DirectSound в текущей Windows-сборке.

**Sparse Runtime** предназначен для многоканального воспроизведения и в текущей Windows-версии поддерживает только ASIO. Автоматического переключения Sparse на Legacy при ошибке нет. Сменить движок можно после остановки всех Cue.

Настройка приложения задаёт движок по умолчанию. Проект сохраняет собственный выбор и восстанавливает его при повторном открытии.

### В разработке

- **Native DSP Effects & Routing:** `Gate`.
- **Generic MIDI Learn / MIDI Map Mode:** назначение MIDI-сообщений на фейдеры, потенциометры, кнопки, команды и параметры эффектов независимо от производителя контроллера.
- **Playlist:** случайный порядок, бесконечный цикл группы и Crossfade между аудиособытиями.
- Undo / Redo.
- Синхронизация между независимыми аудиоустройствами.
- Automatic Silence Trim.
- MIDI Time Code (MTC) Output Cue.
- Экспорт Text Score / Cue Sheet в PDF и DOCX, редактирование шаблонов экспорта.
- Интеграция с Windows: открытие `.tsq` двойным щелчком и передача проекта уже запущенному экземпляру.
- Дополнительные улучшения Save as Bundle.

### Известные ограничения

- При высокой нагрузке Dante Virtual Soundcard в Legacy может возникать замедление воспроизведения при пяти и более одновременно звучащих Cue.
- Sparse Runtime в текущей Windows-версии поддерживает только ASIO; автоматического перехода на Legacy при ошибке нет.
- После восстановления аудиоустройства Cue не запускаются автоматически повторно.
- Полная синхронизация между независимыми аудиоустройствами с отдельными аппаратными генераторами тактовой частоты пока не реализована.
- Совместимость со всеми моделями аудиоинтерфейсов, драйверами, частотами дискретизации, размерами буфера и конфигурациями каналов не гарантируется.
- Текущая версия предназначена для Windows; macOS-сборка недоступна.
- Поддержка до 256 одновременно активных Audio Cue на одном выходном устройстве остаётся целевым показателем проектирования, а не гарантированной возможностью текущей версии.

Подробные ограничения приведены в [KNOWN_ISSUES.md](KNOWN_ISSUES.md). Состояние реализованных и планируемых функций — в [FEATURES.md](FEATURES.md). История изменений — в [CHANGELOG.md](CHANGELOG.md).

### Перед использованием

- Проверьте аудиоинтерфейс, тип драйвера, частоту дискретизации, размер буфера и маршрутизацию на целевой системе.
- Проведите регрессию GO, Stop, Pause / Resume, Loop, Live Cue Editing, автоматизации, MIDI и OSC.
- Храните резервные копии проектов.
- Не используйте Beta-сборку как единственную систему воспроизведения ответственного мероприятия без предварительной проверки на целевом оборудовании и подготовки резервного сценария.

### Как сообщить об ошибке

При отправке сообщения об ошибке по возможности укажите:

- версию TaSQ;
- версию Windows;
- модель аудиоинтерфейса;
- используемый драйвер: ASIO, WASAPI или DirectSound;
- sample rate и размер буфера;
- количество выходных каналов и одновременно воспроизводимых Audio Cue;
- точные шаги, после которых возникла проблема;
- диагностические логи TaSQ. Логи обновляются после полного закрытия программы.

Не прикладывайте конфиденциальные шоу-проекты, личные данные или аудиоматериалы, на публикацию которых у вас нет прав.

### Лицензия и распространение

Использование и распространение регулируются лицензией, размещённой в репозитории. Если файл лицензии отсутствует, не следует считать исходный код свободным для использования, изменения или распространения.

------------------------------------------------------------------------

## English version

**TaSQ** is an application for controlling audio and control events during theatre, concerts, and other live events.

- **Version:** `0.9.3 Beta`
- **Platform:** Windows x64
- **Status:** The main feature set is implemented. The Beta build has been tested with a limited set of audio interfaces and drivers; compatibility with all hardware configurations is not guaranteed.

### Main features

- Create and manage Audio Cues, groups, and playback sequences.
- Normal, Playlist, All Cues, and Timeline modes; Auto-Continue and Auto-Follow.
- Simultaneous playback of multiple Audio Cues, Loop, Pause / Resume, Stop, and StopFade.
- Master Volume, Cue Trim, routing, Speed / Pitch, and Volume Automation.
- Playback Fade In / Fade Out and Fade Curve selection.
- The Fade visualization on the Waveform follows the selected Fade Curve, including Custom.
- `Insert` panel for `Audio Cue` events, `Send` routing (for `Audio Cue` and `Group`), logical `FX Returns` buses with vertical channel faders, and built-in multichannel `Parametric EQ` (`Ø Polarity`, live `RTA` with `Peak Hold`), `Compressor` (Pro-C 2-style), `Limiter` (Pro-L 2-style), `Delay`, `Reverb` (user-created `Decay Rate EQ` and `Post-EQ` bands), and `Resonance Suppressor` (`soothe3`-style) with spatial tail ring-out and latency compensation in both `Legacy` and `Sparse Runtime`.
- Waveform Seek with transport-state preservation.
- Runtime editing of Fade, Loop, Loop Region, Loop Count, and Custom Start / End for an active Cue.
- Two playback engines: Legacy (Rodio) and Sparse Runtime.
- MIDI Output and OSC Output.
- Separate playback-engine preferences for the application and each project.
- Per-Cue output-device selection.
- Event-driven audio-device detection, endpoint issue indicators, and recovery in selected configurations.
- MIDI Learn for core transport and navigation commands.

### Unreleased changes (post-0.9.3 Beta — Stage 5.6)

- Added the native N-channel `Resonance Suppressor` (`Soft` / `Hard`, `Depth`, `Sharpness`, `Selectivity`, `Attack` / `Release`, `Quality`: `Low Latency`..`Ultra`, `Oversampling`: `1x / 2x / 4x`, `Linked` / `Mid/Side` / `Per-Ch` with `M/S Balance`, `Delta`, `Trim`, `Mix`, per-channel participation `Ch 1..N`, presets, interactive EQ weighting curve with arbitrary nodes and outer `HPF`/`LPF`, live input spectrum, and real-time reduction trace) across `Cue Insert` and `FX Returns` in both `Legacy` and `Sparse Runtime`.
- Added delay compensation (PDC): parallel `FX Returns` and dry output are aligned on shared endpoints, simultaneous group Cue launches compensate differences in `Cue Insert` latency, and live `Quality` / `Oversampling` switching preserves STFT history rings without silence dropouts while sharing FFT plans.

### Changes in 0.9.3 Beta compared with 0.9.27 Beta

- Added the bottom `Insert` panel for `Audio Cue` events with a standalone `+` button, row-aligned slot cards connected by `->` arrows with automatic line wrapping when overflowing panel width, plain effect titles without parameter values or `[BYPASS]` (status shown via the `ON`/`OFF` toggle), right-click slot replacement, and post-Cue Volume/Fade, pre-Channel Routing processing in both `Legacy` and `Sparse Runtime`.
- Added a `Send` tab (for `Audio Cue` and `Group` events, `Pre`/`Post`, auto-closing `+ Add Send` picker) and logical `FX Returns` buses that route wet audio automatically back to each sending Cue's output endpoint and channels with centered vertical channel faders matching `I/O Routing` / `Trim`.
- Added multichannel `Parametric EQ` (`Ø Polarity`, `Bypass`, arbitrary bands with `HPF` / `LPF` edge restriction, click-through protection, live `RTA` with `Peak Hold`), `Compressor` (Pro-C 2-style), and `Limiter` (Pro-L 2-style) with framed parameter sections, larger grab handles, and compact fixed-size windows.
- Added spatial N-channel `Delay` (fixed window sizing at extreme handle positions, framed controls) and algorithmic `Reverb` (`Space`, dynamic user-created `Decay Rate EQ` and `Post-EQ` bands with `HPF`/`LoSh`/`Bell`/`HiSh`/`LPF` mode switching, `Ducking`, `Auto-Gate`, `Freeze`, per-channel participation, and live `RTA` across both `Cue Insert` and `FX Returns`) with natural tail ring-out across `EOF`, `Cue End`, `Pause Selected`, `Pause All`, `Stop`, `Fade Out + Stop`, and `Stop All` (including `Pause All` followed by `Stop` / `Stop All`) in both `Legacy` and `Sparse Runtime`.
- Enabled `Resume Selected` for paused `Group` cues, centered faders across `I/O Routing`, `Trim`, `Send`, and `FX Returns` (plus centered `Post`/`Pre` controls), and locked the top-bar `Notes` editor height and transport-bar `MASTER` percentage readout width (`0%..100%`).

### Changes in 0.9.27 Beta compared with 0.9.26 Beta

- Fixed pending launch cancellation when triggering `Fade Out` with `Stop target when fade finished`: pending `Pre-Wait`, `Post-Wait`, and queued child launches in groups (`Normal`, `Playlist`, `All Cues`, `Timeline`, and nested groups) are cancelled while already-playing audio fades out smoothly.
- Fixed `Pause` and `Resume` for `Fade In` / `Fade Out` in both `Legacy` and `Sparse Runtime`, freezing fade progress and preserving the remaining duration.
- Separated `Fade In` / `Fade Out` from `Continue` chains: Fade modulates only currently playing targets, no longer suppresses target `Auto-Continue` / `Auto-Follow` chains, and follows its own `Continue` configuration (`Nothing`, `Auto-Continue`, `Auto-Follow`).
- Fixed `Pause` and `Resume` for `Pre-Wait` and `Post-Wait` delays (including `Post-Wait` on `Fade` cues with `Auto-Continue`, even when `Post-Wait` is longer than the fade duration), freezing countdown display while paused and resuming from the remaining duration.

### Changes in 0.9.26 Beta compared with 0.9.25 Beta

- Fixed backward Waveform Seek while Playing / Paused: after the first Seek, a new position is no longer restricted by the previous Seek position.
- The configured Cue Start is now separate from the initial position of a playback instance. When a Stopped Cue starts from a stored position, that position does not become a new Cue Start or the lower bound for later Seek operations.
- Fade In after starting from a stored position and after subsequent Seeks is evaluated relative to the configured Cue Start and the actual source-media position.
- Fade Out behavior remains unchanged.
- The fix works in both Legacy and Sparse.

### Changes in 0.9.25 Beta compared with the 0.9.2 Preview description

- Fixed live editing of Playback Fade In / Fade Out and Fade Curves. After a duration or curve change, gain is recalculated from the current playback position and the new envelope without an unexpected audible-volume reset. Legacy and Sparse use the same evaluator.
- Fixed Waveform Seek while Playing / Fading and Paused: an active Cue continues from the new position or remains paused. For a Stopped Cue, the next start position is stored; the global Pause All gate is not released.
- Added runtime editing of Loop Enable / Disable, Loop Start, Loop End, and Loop Count without stopping the active Cue. Finite → Finite preserves completed passes; Infinite → Finite starts a new count.
- Added runtime editing of Custom Start / End. Moving Custom Start does not trigger an automatic Seek or rewind the playhead. In a finite Loop, earlier passes run to Loop End; the final pass may end at Custom End, followed by Fade Out.
- Added a persistent Fade Curve visualization in the Inspector for Playback and Fade In / Fade Out events. Built-in curves are read-only; control-point editing is available only for Custom.
- The Fade visualization directly on the Waveform follows the selected Fade Curve, including Custom.
- Fade visualizations are placed beside their controls when the Inspector is wide enough and move below them when space is limited.
- Renamed the `Timing & Continue` tab to `Timing & Triggers` and moved Time Triggers into this tab. Event Target / Content now occupies the former Timing & Continue section area.
- Sparse audio-device selectors in Settings and Cue routing show ASIO devices only and display the `ASIO only` label.
- `None` and `All Active` are separate targets for Play / Stop / Pause / Fade events. New events without an explicitly selected target remain `None` and show an error outline and tooltip; Play with `None` remains an error. Previously saved `None` values also remain `None`.
- Paused Cues use a yellow outline and a pause icon to the left of the Cue icon, without a yellow row fill. Event-state outlines use a 2 px stroke.
- Built-in themes use consistent field-border colors and have WCAG AA contrast regression checks for text and non-text indicators; Custom remains user-controlled.
- Standard input padding is 1 px; Daily Local Time and Pitch / Speed Mode use 2 px. I/O Routing and Trim dB fields are centered under their faders with a 2 px margin; bottom transport/status controls are vertically aligned.
- Fixed the Rust warning caused by an unused assignment to `dragging_region_marker` in the Waveform Editor.

All other features described for TaSQ 0.9.2 Preview are retained and continue to function. The updates listed above do not remove or replace the other 0.9.2 capabilities.

### Playback engines

**Legacy (Rodio)** supports ASIO, WASAPI, and DirectSound in the current Windows build.

**Sparse Runtime** is designed for multichannel playback and currently supports ASIO only on Windows. It does not automatically fall back to Legacy if initialization fails. The playback engine can be changed only after all Cues have stopped.

The application setting defines the default engine. Each project stores its own selection and restores it when reopened.

### In development

- **Native DSP Effects & Routing:** `Gate`.
- **Generic MIDI Learn / MIDI Map Mode:** map MIDI messages to faders, knobs, buttons, commands, and effect parameters independently of controller brand.
- **Playlist:** random playback order, infinite group loop, and crossfade between audio events.
- Undo / Redo.
- Synchronization between independent audio devices.
- Automatic Silence Trim.
- MIDI Time Code (MTC) Output Cue.
- Text Score / Cue Sheet export to PDF and DOCX, with editable export templates.
- Windows integration: open `.tsq` files by double-clicking and pass projects to an already running instance.
- Further Save as Bundle improvements.

### Known limitations

- Under high Dante Virtual Soundcard load, Legacy may slow down when five or more Cues are sounding simultaneously.
- Sparse Runtime currently supports ASIO only on Windows and does not automatically fall back to Legacy if initialization fails.
- Cue playback does not automatically resume after audio-endpoint recovery.
- Full synchronization between independent audio devices with separate hardware clocks has not yet been implemented.
- Compatibility with every audio interface, driver, sample rate, buffer size, and channel configuration is not guaranteed.
- The current release targets Windows; a macOS build is not available.
- Support for up to 256 simultaneously active Audio Cues on one output device remains a design target, not a guaranteed capability of the current version.

See [KNOWN_ISSUES.md](KNOWN_ISSUES.md) for detailed limitations. The status of implemented and planned features is in [FEATURES.md](FEATURES.md). Version history is in [CHANGELOG.md](CHANGELOG.md).

### Before using TaSQ

- Check the audio interface, driver, sample rate, buffer size, and routing on the target system.
- Run regression checks for GO, Stop, Pause / Resume, Loop, Live Cue Editing, automation, MIDI, and OSC.
- Keep backup copies of your projects.
- Do not rely on a Beta build as the only playback system for a critical show until it has been tested on the target hardware and a fallback plan is ready.

### How to report an error

When sending an error message, please include the following information if possible:

- the TaSQ version;
- the Windows version;
- the audio interface model;
- the driver being used: ASIO, WASAPI, or DirectSound;
- sample rate and buffer size;
- the number of output channels and simultaneously played Audio Cue;
- the exact steps after which the problem occurred;
- TaSQ diagnostic logs. The logs are updated after the program is completely closed.

Do not attach confidential show projects, personal data, or audio materials for which you do not have the right to publish.

### License and distribution

Use and distribution are governed by the license published in the repository. If no license file is present, do not assume that the source code may be freely used, modified, or redistributed.
