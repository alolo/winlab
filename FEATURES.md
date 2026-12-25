# TaSQ — возможности и состояние функций

## Русская версия

Этот документ описывает возможности TaSQ 0.9.3 Beta и функции, которые ещё находятся в разработке. Проверка на отдельных конфигурациях не означает гарантированной совместимости со всеми компьютерами и аудиодрайверами.

### Реализовано

**Cue и группы**

- Создание, редактирование и воспроизведение Audio Cue.
- Группы и режимы Normal, Playlist, All Cues и Timeline.
- Auto-Continue и Auto-Follow, включая автоматические цепочки вложенных групп.
- Пауза и возобновление поддерживаются для Audio Cue, групп (включая `Resume Selected`), событий Fade In / Fade Out (с заморозкой огибающей, активного `Post-Wait` при `Auto-Continue` и оставшейся длительности, включая случаи `Post-Wait` длиннее фейда) и ожиданий Pre-Wait / Post-Wait.
- События Fade Out с включённым `Stop target when fade finished` отменяют ожидающие Pre-Wait / Post-Wait и подготовленные дочерние запуски целевых групп; события Fade In / Fade Out не блокируют Continue-цепочки целей и выполняют собственный режим Continue.
- Сохранение проектов и повторное открытие с восстановлением настроек проекта.
- Stop для отдельной Cue и Stop All.

**Аудиовоспроизведение**

- Одновременное воспроизведение нескольких Audio Cue.
- Loop для аудиособытий, Pause / Resume и StopFade.
- Master Volume, Cue Trim, Volume Automation, Speed / Pitch.
- Live-редактирование Playback Fade In / Fade Out и Fade Curve. После изменения длительности или кривой gain пересчитывается по текущей позиции воспроизведения и новой огибающей; Legacy и Sparse используют общий evaluator.
- Визуализация Fade непосредственно на Waveform соответствует выбранной Fade Curve, включая Custom.
- Waveform Seek во время Playing / Fading и Paused с сохранением состояния транспорта; повторный Seek может перемещаться назад за предыдущую позицию без Stop. Для Stopped Cue сохраняется позиция следующего запуска, отдельно от настроенного Cue Start. Fade In рассчитывается относительно Cue Start и фактической позиции исходного файла; общий Pause All gate не снимается.
- Runtime-редактирование Loop Enable / Disable, Loop Start, Loop End и Loop Count активной Cue без непреднамеренной остановки или перезапуска.
- При изменении конечного количества проходов Finite → Finite сохраняется число уже завершённых проходов; переход Infinite → Finite начинает новый отсчёт.
- Fade In / Fade Out привязаны к Cue Start / End, а не к каждому Loop pass: Fade In не перезапускается на каждом проходе, Fade Out выполняется после завершения конечного Loop.
- Runtime-редактирование Custom Start / End активной Cue.
- Перемещение Custom Start не вызывает автоматический Seek вперёд и не перематывает playhead назад.
- Для конечного Loop ранние проходы выполняются полностью от Loop Start до Loop End. Последний проход может завершиться на Custom End, затем выполняется Fade Out и Cue завершается.
- Изменение маршрутизации и выходных уровней во время воспроизведения.
- Индивидуальный выбор выходного устройства для Audio Cue; Cue с Global default используют устройство приложения, а явно закреплённые Cue работают через выбранный endpoint.
- Выбор Legacy (Rodio) или Sparse Runtime. Настройка движка сохраняется отдельно для приложения и каждого проекта. В режиме Sparse списки выбора аудиоустройств показывают только ASIO.
- Восстановление аудиоустройств и индикация проблем endpoint в проверенных конфигурациях.

**DSP и эффекты**

- Панель `Insert` для `Audio Cue` с кнопкой `+`, выравниванием слотов со стрелками `->` и автоматическим переносом на новую строку при нехватке ширины, чистыми названиями эффектов на карточках (без значений и `[BYPASS]`, статус показан кнопкой `ON`/`OFF`) и заменой эффекта по правому клику; обработка выполняется после громкости события (`Cue Volume` / `Fade`) и до `Channel Routing` в `Legacy` и `Sparse Runtime`.
- Посылы `Send` (`Audio Cue` и `Group`, `Pre-Fader` / `Post-Fader`, автозакрытие списка `+ Add Send`) и логические шины `FX Returns` с отцентрированными вертикальными канальными фейдерами (`I/O Routing` / `Trim`), пиковыми индикаторами, `Mute`, `Flush` и автоматическим возвратом на аудиоустройство и выходы исходной `Cue`.
- `Parametric EQ` с переворотом фазы (`Ø Polarity`), `Bypass`, произвольным числом полос (`Bell`, `Low Shelf`, `High Shelf`, `Notch`; крайние полосы могут работать как `HPF` / `LPF`), интерактивным графиком, встроенным `RTA` (`20 Hz .. 20 kHz`, `-90 .. 0 dBFS`, `Peak Hold`, `Clear Peaks`) и защитой окна от сквозных кликов.
- `Compressor` (стиль Pro-C 2: 8 алгоритмов с отражением колена на кривой, `Range`, `Hold`, `Auto-Release`, `Auto-Makeup`, `Lookahead`, Sidechain `HPF`/`LPF`/`Audition`, `Mix`, `Linked` / `Per-Ch`) и `Limiter` (стиль Pro-L 2: 8 алгоритмов, `Attack`, `Lookahead`, `1x..4x Oversampling`, `4x True Peak (ISP)`, `LUFS-M`, `Soft-Clip`, `Audition Δ`, `Linked` / `Per-Ch`) с живыми графиками, осциллографом, рамками секций и компактными стабильными окнами.
- Пространственные N-канальные `Delay` (`ms` / `BPM Sync`, `Tap Tempo`, `Parallel` / `Ping-Pong`, `Cross-Feed`, `HPF`/`LPF` и `Drive` в обратной связи, модуляция, `Dry` / `Wet` / `Mix`, выборочное участие каналов `Ch 1..N`, рамки колонок параметров и стабильный размер окна) и `Reverb` (`Space`, `Decay`, динамический `Decay Rate EQ` и динамический `Post-EQ` со свободным созданием/удалением точек, зарезервированной строкой настроек выбранной полосы и режимами `HPF`/`Low Shelf`/`Bell`/`High Shelf`/`LPF`, `Brightness`, `Character`, `Distance`, `Pre-Delay`, `Stereo Width`, `Ducking`, `Auto-Gate`, `Freeze`, живой `RTA` с `Peak Hold` в `Cue Insert` и `FX Returns`, `Dry` / `Wet` / `Mix`, выборочное участие каналов `Ch 1..N`). Пространственные хвосты в `Cue Insert` и `FX Returns` естественно доигрывают до конца при `EOF`, `Cue End`, `Pause Selected`, `Pause All` (без повторного запуска хвоста при последующем `Stop` / `Stop All`), `Resume`, `Stop`, `Fade Out + Stop target when fade finished` и `Stop All` в `Legacy` и `Sparse Runtime`.
- Динамический подавитель резонансов `Resonance Suppressor` (`Soft` / `Hard`, `Depth`, `Sharpness`, `Selectivity`, `Attack` / `Release`, `Quality`: `Low Latency`..`Ultra`, `Oversampling`: `1x / 2x / 4x`, `Linked` / `Mid/Side` / `Per-Ch`, `M/S Balance`, `Delta`, `Trim`, `Mix`, выборочное участие каналов `Ch 1..N`, пресеты, интерактивная EQ-кривая взвешивания, живой спектр + динамический вырез) в `Cue Insert` и `FX Returns`, с компенсацией задержки параллельных шин `FX Returns`, выравниванием одновременных групповых запусков при разной задержке `Cue Insert` и бесшовным live-переключением `Quality` / `Oversampling` в `Legacy` и `Sparse Runtime`.

**Inspector и управление**

- Постоянная визуализация выбранной Fade Curve для Playback и Fade In / Fade Out events.
- Встроенные кривые доступны для просмотра; редактирование контрольных точек доступно только для Custom.
- Адаптивное расположение Fade Preview: справа от настроек при достаточной ширине, ниже — при узком Inspector.
- Вкладка `Timing & Triggers` содержит `Pre-Wait`, `Post-Wait`, `Continue`, `Hotkey` и `Time Triggers`.
- `Event Target / Content` отображается в основной области Inspector на месте прежней секции Timing & Continue.
- Для событий Play / Stop / Pause / Fade `None` отделён от `All Active`; новые события без адресата получают `None` и показывают ошибку до выбора цели.
- Пауза Cue обозначается жёлтой рамкой и значком паузы без изменения заливки строки.
- Готовые темы проходят автоматические проверки контрастности текста и нетекстовых индикаторов; пользовательская тема сохраняет собственную палитру.

**MIDI и OSC**

- MIDI Output проверен с Allen & Heath dLive S5000 + DM32.
- OSC Output проверен с Resolume Arena.
- MIDI Learn для основных транспортных и навигационных команд.

**Проверенные конфигурации**

В отдельных испытаниях использовались ASIO, WASAPI и DirectSound, а также Focusrite Scarlett 2i2, TASCAM US-4x4, TASCAM US-366, Sound Blaster Omni, Gigaport EX и Dante Virtual Soundcard. Sparse Runtime проверялся через DVS ASIO и TASCAM US-366 ASIO. Это перечень проверенных конфигураций, а не гарантия совместимости со всеми режимами этих устройств.

Длительный тест Loop проведён на TASCAM US-366 ASIO: 12 одновременно звучащих Cue, 48 kHz, буфер 256 frames, около 4 часов 23 минут.

### В разработке и планах

- **Native DSP Effects & Routing:** `Gate`.
- **Generic MIDI Learn / MIDI Map Mode:** назначение MIDI-сообщений на фейдеры, потенциометры, кнопки, команды и параметры эффектов независимо от производителя контроллера.
- **Playlist:** случайный порядок, бесконечный цикл группы и Crossfade между аудиособытиями.
- Undo / Redo.
- Синхронизация между независимыми аудиоустройствами.
- Automatic Silence Trim.
- MIDI Time Code (MTC) Output Cue.
- Экспорт Text Score / Cue Sheet в PDF и DOCX, настройка шаблонов экспорта.
- Интеграция с Windows: открытие `.tsq` двойным щелчком и передача проекта уже запущенному экземпляру.
- Дополнительные улучшения Save as Bundle.

Цель дальнейшего развития движка — поддержка до 256 одновременно звучащих Audio Cue на одном endpoint. Это целевой показатель, а не заявленная возможность текущей Beta-версии.

### Не входит в текущую Beta-версию

- macOS-версия.
- Полная синхронизация независимых аудиоустройств.
- Универсальная гарантия производительности для любого количества Cue и любой Dante / ASIO-конфигурации.
- Запланированный DSP-эффект (`Gate`), универсальный MIDI Map Mode и функции, отмеченные как находящиеся в разработке.

Подробные ограничения приведены в [KNOWN_ISSUES.md](KNOWN_ISSUES.md).

------------------------------------------------------------------------

## English version

This document describes the features available in TaSQ 0.9.3 Beta and capabilities that are still in development. Testing with selected configurations does not guarantee compatibility with every computer or audio driver.

### Implemented

**Cues and groups**

- Create, edit, and play Audio Cues.
- Cue groups and Normal, Playlist, All Cues, and Timeline modes.
- Auto-Continue and Auto-Follow, including automatic sequences in nested groups.
- Pause and resume are supported for Audio Cues, Group cues (including `Resume Selected`), Fade In / Fade Out events (freezing the envelope, active `Auto-Continue` `Post-Wait`, and remaining duration, including when `Post-Wait` exceeds the fade duration), and Pre-Wait / Post-Wait delays.
- Fade Out events with `Stop target when fade finished` enabled cancel pending Pre-Wait / Post-Wait and queued child launches in target groups; Fade In / Fade Out events do not suppress target Continue chains and execute their own Continue mode.
- Save projects and reopen them with project settings restored.
- Stop an individual Cue and Stop All.

**Audio playback**

- Simultaneous playback of multiple Audio Cues.
- Loop for audio events, Pause / Resume, and StopFade.
- Master Volume, Cue Trim, Volume Automation, and Speed / Pitch.
- Live editing of Playback Fade In / Fade Out and Fade Curves. After a duration or curve change, gain is recalculated from the current playback position and the new envelope; Legacy and Sparse use the same evaluator.
- The Fade visualization directly on the Waveform follows the selected Fade Curve, including Custom.
- Waveform Seek while Playing / Fading and Paused preserves the transport state; repeated Seek can move backward beyond the previous Seek position without Stop. For a Stopped Cue, the next start position is stored separately from the configured Cue Start. Fade In is evaluated relative to Cue Start and the actual source-media position; the global Pause All gate is not released.
- Runtime editing of Loop Enable / Disable, Loop Start, Loop End, and Loop Count for an active Cue without unintended stopping or restarting.
- When changing finite loop counts (Finite → Finite), the number of completed passes is preserved; changing Infinite → Finite starts a new count.
- Fade In / Fade Out are tied to Cue Start / End rather than each Loop pass: Fade In does not restart on every pass, and Fade Out runs after the finite Loop completes.
- Runtime editing of Custom Start / End for an active Cue.
- Moving Custom Start does not trigger an automatic forward Seek or rewind the playhead.
- In a finite Loop, earlier passes run fully from Loop Start to Loop End. The final pass may end at Custom End, followed by Fade Out and Cue completion.
- Live routing and output-level changes during playback.
- Per-Cue output-device selection; Cues using Global default follow the application device, while explicitly routed Cues use their selected endpoint.
- Legacy (Rodio) and Sparse Runtime selection. The engine preference is stored separately for the application and each project. Sparse device selectors show ASIO endpoints only.
- Audio-device recovery and endpoint issue indication in selected configurations.

**DSP & Effects**

- `Insert` panel for `Audio Cue` events with a `+` menu button, row-aligned slot cards connected by `->` arrows that wrap automatically across rows when overflowing width, plain effect labels without parameter values or `[BYPASS]` (bypass state shown via `ON`/`OFF`), and right-click slot replacement; insert processing runs post-Cue Volume/Fade and pre-Channel Routing in both `Legacy` and `Sparse Runtime`.
- `Send` routing (`Audio Cue` and `Group`, `Pre-Fader` / `Post-Fader`, auto-closing `+ Add Send` picker) and logical `FX Returns` buses with centered vertical channel faders matching `I/O Routing` / `Trim`, peak meters, `Mute`, `Flush`, and automatic return to each sending Cue's output endpoint and channels.
- Built-in `Parametric EQ` with `Ø Polarity` phase inversion, `Bypass`, arbitrary bands (`Bell`, `Low Shelf`, `High Shelf`, `Notch`, with `HPF` / `LPF` at the outermost frequency edges), interactive plot editing, live post-EQ `RTA` (`20 Hz .. 20 kHz`, `-90 .. 0 dBFS`, `Peak Hold`, `Clear Peaks`), and click-through protection across the EQ window.
- `Compressor` (Pro-C 2-style: 8 styles reflected on the knee curve, `Range`, `Hold`, `Auto-Release`, `Auto-Makeup`, `Lookahead`, sidechain `HPF`/`LPF`/`Audition`, `Mix`, `Linked` / `Per-Ch`) and `Limiter` (Pro-L 2-style: 8 styles, `Attack`, `Lookahead`, `1x..4x Oversampling`, `4x True Peak (ISP)`, `LUFS-M`, `Soft-Clip`, `Audition Δ`, `Linked` / `Per-Ch`) with live graphs, history scope, framed parameter columns, and compact stable windows.
- Spatial N-channel `Delay` (`ms` / `BPM Sync`, `Tap Tempo`, `Parallel` / `Ping-Pong`, feedback `Cross-Feed`, `HPF`/`LPF`, `Drive`, modulation, `Dry` / `Wet` / `Mix`, per-channel participation `Ch 1..N`, framed parameter sections, fixed window sizing at extreme settings) and `Reverb` (`Space`, `Decay`, dynamic `Decay Rate EQ` and dynamic `Post-EQ` with user-created/deleted nodes, fixed-height selected-band strip, and `HPF`/`Low Shelf`/`Bell`/`High Shelf`/`LPF` mode switching, `Brightness`, `Character`, `Distance`, `Pre-Delay`, `Stereo Width`, `Ducking`, `Auto-Gate`, `Freeze`, live `RTA` with `Peak Hold` across both `Cue Insert` and `FX Returns`, `Dry` / `Wet` / `Mix`, per-channel participation `Ch 1..N`). Spatial tails in both `Cue Insert` and `FX Returns` naturally ring out across `EOF`, `Cue End`, `Pause Selected`, `Pause All` (without later resuming the tail on `Stop` / `Stop All`), `Resume`, `Stop`, `Fade Out + Stop target when fade finished`, and `Stop All` in both `Legacy` and `Sparse Runtime`.
- `Resonance Suppressor` (`Soft` / `Hard`, `Depth`, `Sharpness`, `Selectivity`, `Attack` / `Release`, `Quality`: `Low Latency`..`Ultra`, `Oversampling`: `1x / 2x / 4x`, `Linked` / `Mid/Side` / `Per-Ch`, `M/S Balance`, `Delta`, `Trim`, `Mix`, per-channel participation `Ch 1..N`, presets, interactive EQ weighting curve, live input + dynamic reduction spectral view) across `Cue Insert` and `FX Returns`, with parallel `FX Returns` delay compensation (PDC), synchronized group launch alignment for mismatched `Cue Insert` latencies, and history-preserving live `Quality` / `Oversampling` switching in both `Legacy` and `Sparse Runtime`.

**Inspector and controls**

- Persistent visualization of the selected Fade Curve for Playback and Fade In / Fade Out events.
- Built-in curves are read-only; control-point editing is available only for Custom.
- Adaptive Fade Preview layout: beside the controls when there is enough width, below them when the Inspector is narrow.
- The `Timing & Triggers` tab contains `Pre-Wait`, `Post-Wait`, `Continue`, `Hotkey`, and `Time Triggers`.
- `Event Target / Content` is displayed in the main Inspector area where the former Timing & Continue section was located.
- `None` is separate from `All Active` for Play / Stop / Pause / Fade targets; new events without a target default to `None` and are flagged until configured.
- Paused Cues use a yellow outline and pause icon without changing the row fill.
- Built-in themes have automated contrast checks for text and non-text indicators; the Custom palette remains user-controlled.

**MIDI and OSC**

- MIDI Output tested with Allen & Heath dLive S5000 + DM32.
- OSC Output tested with Resolume Arena.
- MIDI Learn for core transport and navigation commands.

**Tested configurations**

Selected tests used ASIO, WASAPI, and DirectSound, as well as Focusrite Scarlett 2i2, TASCAM US-4x4, TASCAM US-366, Sound Blaster Omni, Gigaport EX, and Dante Virtual Soundcard. Sparse Runtime was tested through DVS ASIO and TASCAM US-366 ASIO. This is a list of tested configurations, not a compatibility guarantee for every mode of these devices.

A long-duration Loop test used TASCAM US-366 ASIO: 12 simultaneously sounding Cues, 48 kHz, a 256-frame buffer, and approximately 4 hours 23 minutes.

### In development and planned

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

A long-term engine target is support for up to 256 simultaneously sounding Audio Cues on one endpoint. This is a development target, not a capability claimed for the current Beta version.

### Not included in the current Beta version

- macOS version.
- Full synchronization between independent audio devices.
- A universal performance guarantee for any number of Cues or any Dante / ASIO configuration.
- The planned DSP effect (`Gate`), generic MIDI Map Mode, and other features listed above as in development.

See [KNOWN_ISSUES.md](KNOWN_ISSUES.md) for detailed limitations.
