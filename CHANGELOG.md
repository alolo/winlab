# TaSQ — история изменений / Changelog

## Русская версия

### В разработке (Stage 5.6 — после 0.9.3 Beta)

**Resonance Suppressor и оптимизация задержки (PDC / STFT)**

- **Resonance Suppressor (`soothe3`-style):** добавлен нативный N-канальный спектральный подавитель резонансов (STFT Overlap-Add по всем `1..=N` каналам без аллокаций в аудиоколбэке, режимы `Soft` / `Hard`, `Depth`, `Sharpness`, `Selectivity`, `Attack` / `Release`, `Quality`: `Low Latency`..`Ultra`, `Oversampling`: `1x / 2x / 4x`, связывание `Linked` / `Mid/Side` с `M/S Balance` / `Per-Ch`, `Delta`, `Trim`, `Mix`, выборочное участие каналов `Ch 1..N`, пресеты, интерактивная EQ-кривая частотного взвешивания с произвольными точками и крайними `HPF`/`LPF`, живой спектр и кривая динамического выреза) для `Cue Insert` и `FX Returns` в `Legacy` и `Sparse Runtime`.
- **Компенсация задержки (PDC) и оптимизация live-переключения:** добавлено выравнивание параллельных шин `FX Returns` с прямым сухим трактом, межканальное выравнивание одновременных запусков в группах при разной задержке `Cue Insert`, сохранение буферов истории при живом переключении `Quality` / `Oversampling` (без провала тишины), однопроходный расчёт FFT в режиме `Linked` и кэширование FFT-планов между перезапусками Cue.

### 0.9.3 Beta

**DSP, Cue Insert, Send / FX Returns, Dynamics, Delay и Reverb**

- **Вкладка Insert и интеграция DSP:** для `Audio Cue` добавлена нижняя вкладка `Insert` с кнопкой `+` (меню доступных эффектов), ровным выравниванием карточек слотов со стрелками `->` и автоматическим переносом на следующую строку при переполнении ширины, чистыми названиями эффектов без параметров и `[BYPASS]` (состояние отражает кнопка `ON`/`OFF`) и быстрой заменой эффекта по правому клику. Обработка выполняется после громкости события (`Cue Volume` / `Fade`) и до `Channel Routing` в обоих движках — `Legacy` и `Sparse Runtime`.
- **Send и логические шины FX Returns:** добавлены вкладка `Send` (для `Audio Cue` и `Group`, режим `Pre-Fader` / `Post-Fader`, автозакрытие выпадающего списка `+ Add Send` после выбора шины) и панель `FX Returns` с отцентрированными вертикальными канальными фейдерами в стиле `I/O Routing` / `Trim` (сброс в `0 dB` двойным кликом, пиковые индикаторы, `Mute` и кнопка `Flush`). Обработанные сигналы автоматически возвращаются на аудиоустройство и выходы исходной `Cue` (включая группы с событиями на разных устройствах).
- **Parametric EQ с переворотом фазы (Polarity) и живым RTA:** встроенный многоканальный параметрический эквалайзер с `Ø Polarity`, `Bypass`, произвольным числом точек (`Bell`, `Low Shelf`, `High Shelf`, `Notch`, крайние `HPF` / `LPF`), интерактивным графиком, анализом спектра `RTA` (`20 Hz .. 20 kHz`, `-90 .. 0 dBFS`, линия `Peak Hold`, `Clear Peaks`) в `Legacy` и `Sparse Runtime` и защитой от сквозных кликов.
- **Compressor (Pro-C 2-style) и Limiter (Pro-L 2-style):** многоканальные динамические процессоры без потери нативных каналов (`Linked` / `Per-Ch`, стили `Clean`..`Pumping` с характерными параметрами и отражением колена на кривой и `Transparent`..`Safe`, `Range`, `Hold`, `Auto-Release`, `Auto-Makeup`, `Lookahead`, Sidechain `HPF` / `LPF` / `Audition`, 4x `True Peak (ISP)` и `LUFS-M`, передискретизация `1x / 2x / 4x`, `Soft-Clip`, `Audition Δ`), пресеты, интерактивная кривая (крупные точки и увеличенный радиус захвата, точка `Drive` лимитера по центру наклонной полосы, исправлен краш при высоком `Threshold` компрессора), бегущий осциллограф и компактная двухъярусная компоновка окон с рамками секций без расширения при движении мыши.
- **Delay и сохранение пространственных хвостов:** нативный N-канальный `Delay` (`ms` / `BPM Sync`, `Tap Tempo`, `Parallel` / `Ping-Pong`, `Cross-Feed`, `HPF`/`LPF` и `Drive` в обратной связи, модуляция LFO, `Dry` / `Wet` / `Mix`, выборочное участие каналов `Ch 1..N`, сгруппированные рамками секции параметров и интерактивный дисплей без изменения размера окна даже на крайних значениях `Delay`/`HPF`/`LPF`/`Feedback`). Пространственные хвосты в `Cue Insert` и `Send / FX Returns` естественно доигрывают до затухания при `EOF`, `Cue End`, `Pause Selected`, `Pause All` (без внезапного обрыва и без повторного возобновления хвоста после `Stop` / `Stop All`), `Resume`, `Stop`, `Fade Out + Stop target when fade finished` и `Stop All` в `Legacy` и `Sparse Runtime`.
- **Reverb:** нативный N-канальный алгоритмический ревербератор (`Space`, `Decay`, динамический `Decay Rate EQ` и динамический `Post-EQ` со свободным созданием/удалением точек и фиксированной панелью настроек выбранной полосы, режимы `HPF`/`Low Shelf`/`Bell`/`High Shelf`/`LPF` как в `Parametric EQ`, `Brightness`, `Character`, `Distance`, `Pre-Delay`, `Stereo Width`, `Ducking` с индикатором `DK`, `Auto-Gate`, `Freeze`, `Dry` / `Wet` / `Mix`, выборочное участие каналов `Ch 1..N`, пресеты, живой `RTA` с `Peak Hold` как в `Cue Insert`, так и на шинах `FX Returns`, и естественное доигрывание хвостов в `Legacy` и `Sparse Runtime`).

**Транспорт и полировка интерфейса**

- **Resume Selected для групп:** команда `Resume Selected` теперь возобновляет поставленную на паузу группу (`Group`), сохраняя выбранное подавление автопродолжения только на текущий запуск.
- **Центрирование фейдеров и стабильный UI:** вертикальные фейдеры отцентрированы во всех микшерных полосах (`I/O Routing`, `Trim`, `Send`, `FX Returns`), выровнены кнопки `Post`/`Pre` в `Send`, зафиксирована высота редактора `Notes` в верхней панели и зарезервирована постоянная ширина индикатора `MASTER` в транспортной панели под значения `0%..100%`.

### 0.9.27 Beta

**Управление Fade, Pre-Wait / Post-Wait и Continue**

- **Отмена ожидающих запусков при Fade Out + Stop:** при срабатывании `Fade Out` с включённым `Stop target when fade finished` немедленно отменяются ожидающие `Pre-Wait` / `Post-Wait` запуски целевого Cue и отложенные дочерние события групп (`Normal`, `Playlist`, `All Cues`, `Timeline`, включая вложенные группы), пока уже звучащие события плавно затухают.
- **Пауза и возобновление Fade In / Fade Out:** `Pause` / `Pause All` и `Resume` / `Resume All` корректно замораживают и продолжают как состояние Fade Cue, так и живую огибающую в `Legacy` и `Sparse Runtime` без скачка громкости или досрочного завершения.
- **Независимость Fade от Continue:** события `Fade In` и `Fade Out` изменяют громкость только уже запущенных событий (`Playing` / `FadingIn` / `FadingOut`), не запускают и не снимают с паузы сторонние или остановленные цели, не блокируют цепочки `Auto-Continue` / `Auto-Follow` целевого Cue и штатно выполняют собственный `Continue` (`Nothing`, `Auto-Continue`, `Auto-Follow`).
- **Пауза и возобновление Pre-Wait / Post-Wait:** ожидающие события (`Waiting`) и активные таймеры `Post-Wait` (включая `Post-Wait` у событий `Fade In` / `Fade Out` с `Auto-Continue`, в том числе когда `Post-Wait` длиннее самого фейда) приостанавливаются при `Pause` / `Pause All` с заморозкой обратного отсчёта в таблице и продолжают отсчёт с оставшегося времени при `Resume` / `Resume All` / `GO`.

### 0.9.26 Beta

**Waveform Seek и Playback Fade — исправление позиции Cue**

- Исправлено ограничение повторного Waveform Seek назад во время Playing / Paused: после первого Seek можно перейти на более раннюю позицию без Stop.
- Настроенный Cue Start отделён от начальной позиции конкретного запуска. Сохранённая позиция Stopped Cue больше не становится новым Cue Start и не ограничивает последующие Seek.
- Fade In при запуске с сохранённой позиции и при каждом последующем Seek рассчитывается относительно настроенного Cue Start и фактической позиции исходного файла; предыдущая точка Seek не становится началом огибающей.
- Поведение Fade Out не изменено.
- Исправление проверено в Legacy и Sparse.

### 0.9.25 Beta

**Playback Fade — исправление live-редактирования**

- Исправлено изменение длительности Playback Fade In / Fade Out во время воспроизведения: gain пересчитывается по текущей позиции и актуальной огибающей, без неожиданного сброса слышимого уровня.
- Изменение Fade Curve во время воспроизведения применяется по текущей позиции. Legacy и Sparse используют общий evaluator.
- Сохранены Loop-aware границы, обработка конечного / бесконечного Loop и последний tail.

**Waveform Fade Visualization — исправление отображения**

- Исправлено отображение Fade непосредственно на Waveform: визуальная огибающая соответствует выбранной Fade Curve, включая пользовательскую кривую Custom. Прежнее описание линейной визуализации было ошибочным и удалено.

**Waveform Seek — исправление транспортного состояния**

- Исправлен Seek по Waveform во время Playing / Fading: активная Cue продолжает воспроизведение с новой позиции, а не переходит в Pause.
- Seek во время Paused сохраняет индивидуальную паузу; для Stopped Cue меняется только позиция следующего запуска.
- Сохранены индивидуальная пауза и общий Pause All gate; Seek одной Cue не должен снимать общий gate или менять состояние других Cue.

**Live Loop Editing**

- Добавлено runtime-редактирование Loop Enable / Disable, Loop Start, Loop End и Loop Count для уже активной Cue без непреднамеренной остановки или перезапуска.
- При переходе Finite → Finite сохраняется число уже завершённых проходов.
- При переходе Infinite → Finite начинается новый отсчёт конечного количества проходов.
- Fade In не перезапускается на каждом Loop pass; Fade Out выполняется после завершения всех проходов конечного Loop.

**Live Custom Start / End**

- Добавлено runtime-редактирование Custom Start / End активной Cue.
- Перемещение Custom Start вперёд за playhead не вызывает автоматический Seek; перемещение назад не перематывает playhead.
- Изменение Custom End обновляет актуальную границу завершения и Fade Out. Если новая граница уже позади playhead, Cue завершается по новой границе.
- Loop Region остаётся независимым от Custom End: ранние проходы конечного Loop выполняются полностью, последний проход может завершиться на Custom End с последующим Fade Out.

**Inspector и интерфейс**

- Добавлена постоянно видимая визуализация Fade Curve для Playback и Fade In / Fade Out events.
- Встроенные кривые доступны только для просмотра; редактирование контрольных точек доступно только для Custom.
- Fade Preview располагается справа от настроек при достаточной ширине Inspector и переносится ниже при недостатке места.
- Вкладка `Timing & Continue` переименована в `Timing & Triggers`; `Time Triggers` перенесены в эту вкладку справа от секции Timing & Continue.
- `Event Target / Content` занимает прежнее место секции Timing & Continue в основном Inspector.

**UI, Sparse и безопасность адресации событий**

- В режиме Sparse списки аудиоустройств в настройках и при выборе устройства для Cue показывают только ASIO; добавлена подпись `ASIO only`.
- Для событий Play / Stop / Pause / Fade `None` и `All Active` стали разными значениями. Новые события без выбранного адресата получают `None`, отображаются с красной рамкой и подсказкой; Play с `None` остаётся ошибкой. Старое сохранённое `None` мигрирует в `None`, а не в `All Active`.
- Пауза Cue обозначается жёлтой рамкой и значком паузы слева от значка Cue, без жёлтой заливки строки. Толщина рамок состояний событий установлена в 2 px.
- Для готовых тем унифицирован цвет рамок полей ввода; Custom-тема сохраняет пользовательские цвета. Обычные поля получили внутренний padding 1 px, Daily Local Time и Pitch / Speed Mode — 2 px. dB-поля в I/O Routing и Trim центрированы относительно фейдеров с margin 2 px; элементы нижней панели выровнены по вертикали.
- Добавлены проверки контрастности готовых тем по порогам WCAG AA: 4.5:1 для текста и 3:1 для нетекстовых индикаторов на проверяемых поверхностях, включая варианты Liquid Glass. Пользовательская тема не изменяется.
- Исправлен расчёт композиции прозрачных цветов с учётом premultiplied alpha.

**Исправления**

- Устранено предупреждение Rust о неиспользуемом присваивании `dragging_region_marker` в Waveform Editor.

Все остальные функции, описанные для 0.9.2 Preview, сохранены и продолжают функционировать. Эта запись отражает исправления и изменения относительно описания релиза 0.9.2 Preview.

### 0.9.2 Preview

**Аудиодвижки и многоканальное воспроизведение**

- Добавлен Sparse Runtime — второй рабочий аудиодвижок для Windows ASIO с отдельным путём многоканального PCM-воспроизведения.
- Добавлен выбор Legacy (Rodio) или Sparse Runtime. Настройка движка хранится отдельно для приложения и каждого проекта; при повторном открытии проект восстанавливает собственный выбор.
- Добавлен индивидуальный выбор выходного устройства для Audio Cue в I/O Routing. Cue с Global default следуют настройке приложения, а Cue с закреплённым endpoint продолжают работать через собственный поток при смене глобального устройства.
- Улучшены согласованный запуск нескольких Cue, управление аудиоресурсами при повторном запуске и завершение Audio Worker.
- Добавлено редактирование Playback Fade In / Fade Out и выбранной кривой во время воспроизведения. Gain пересчитывается по текущей позиции воспроизведения и актуальной границе Cue / прохода Loop; Legacy и Sparse используют общий механизм вычисления.
- Добавлен Seek по Waveform во время воспроизведения. Playing Cue продолжается с новой позиции, Paused Cue остаётся на паузе, а для Stopped Cue меняется только позиция следующего запуска. Реализовано для Legacy и Sparse.
- При Seek во время Fade In сохраняется уже пройденное время текущего прохода; Fade Out пересчитывается от новой позиции до актуальной границы Cue / Loop pass. Общая пауза Pause All не снимается.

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

------------------------------------------------------------------------

## English version

### Unreleased (Stage 5.6 — post-0.9.3 Beta)

**Resonance Suppressor and latency / STFT optimizations**

- **Resonance Suppressor (`soothe3`-style):** added a native N-channel spectral dynamic resonance suppressor (STFT Overlap-Add across all `1..=N` native channels with zero audio-thread allocations, `Soft` / `Hard`, `Depth`, `Sharpness`, `Selectivity`, `Attack` / `Release`, `Quality`: `Low Latency`..`Ultra`, `Oversampling`: `1x / 2x / 4x`, `Linked` / `Mid/Side` with `M/S Balance` / `Per-Ch`, `Delta`, `Trim`, `Mix`, per-channel participation `Ch 1..N`, presets, interactive EQ sensitivity weighting curve with arbitrary nodes and outer `HPF`/`LPF`, and live input + reduction spectral display) for `Cue Insert` and `FX Returns` in both `Legacy` and `Sparse Runtime`.
- **Delay compensation (PDC) and live switching optimization:** added sample-accurate parallel PDC between `FX Returns` and dry output, group launch delay alignment across Cues with differing `Cue Insert` latency, history-preserving live `Quality` / `Oversampling` transitions (preventing silence dropouts), single-pass `Linked` forward FFT caching, and shared FFT plan reuse across rapid Cue restarts.

### 0.9.3 Beta

**DSP, Cue Insert, Send / FX Returns, Dynamics, Delay, and Reverb**

- **Insert panel and DSP pipeline integration:** added an `Insert` bottom panel for `Audio Cue` events with a standalone `+` menu button, row-aligned slot cards connected by `->` arrows that wrap onto additional rows when overflowing width, plain effect names without parameter values or `[BYPASS]` (status shown by the `ON`/`OFF` button), and right-click slot replacement. Insert processing runs post-Cue Volume/Fade and pre-Channel Routing in both `Legacy` and `Sparse Runtime`.
- **Send and logical FX Returns:** added a `Send` tab (for `Audio Cue` and `Group` events, `Pre-Fader` / `Post-Fader`, auto-closing `+ Add Send` menu on selection) and an `FX Returns` panel with centered vertical channel faders matching `I/O Routing` / `Trim` (double-click resets to `0 dB`, peak meters, `Mute`, and `Flush`). Wet returns route automatically back to each sending Cue's output device and channels, including groups spanning multiple endpoints.
- **Parametric EQ with Polarity invert and live RTA:** built-in multichannel parametric equalizer with `Ø Polarity` phase inversion, `Bypass`, arbitrary bands (`Bell`, `Low Shelf`, `High Shelf`, `Notch`, plus `HPF` / `LPF` at the outermost frequencies), interactive plot editing, live post-EQ `RTA` spectrum analyzer (`20 Hz .. 20 kHz`, `-90 .. 0 dBFS`, `Peak Hold` trace, `Clear Peaks`) in `Legacy` and `Sparse Runtime`, and click-through protection.
- **Compressor (Pro-C 2-style) and Limiter (Pro-L 2-style):** native N-channel dynamics processors (`Linked` / `Per-Ch`, styles `Clean`..`Pumping` with characteristic voicing reflected on the knee curve and `Transparent`..`Safe`, `Range`, `Hold`, `Auto-Release`, `Auto-Makeup`, `Lookahead`, sidechain `HPF` / `LPF` / `Audition`, 4x `True Peak (ISP)` and `LUFS-M`, `1x / 2x / 4x` oversampling, `Soft-Clip`, `Audition Δ`), presets, interactive curve (larger handles and wider grab radii across effects, centered Limiter `Drive` handle on the sloped ramp, fixed Compressor crash at high `Threshold`), live history scope, and a compact framed two-tier window layout that stays fixed in size during pointer movement.
- **Delay and spatial tail ring-out:** native N-channel `Delay` (`ms` / `BPM Sync`, `Tap Tempo`, `Parallel` / `Ping-Pong`, feedback `Cross-Feed`, `HPF`/`LPF`, `Drive`, LFO modulation, `Dry` / `Wet` / `Mix`, per-channel participation `Ch 1..N`, framed parameter columns, and an interactive timeline display that stays fixed-size even at extreme `Delay`/`HPF`/`LPF`/`Feedback` handle positions). Spatial effect tails in both `Cue Insert` and `Send / FX Returns` naturally ring out across `EOF`, `Cue End`, `Pause Selected`, `Pause All` (without stopping the spatial tail or unexpectedly resuming it later on `Stop` / `Stop All`), `Resume`, `Stop`, `Fade Out + Stop target when fade finished`, and `Stop All` in both `Legacy` and `Sparse Runtime`.
- **Reverb:** native N-channel algorithmic reverb (`Space`, `Decay`, dynamic `Decay Rate EQ` and dynamic `Post-EQ` with user-created/deleted nodes, fixed-height selected-band inspector row, and `HPF`/`Low Shelf`/`Bell`/`High Shelf`/`LPF` mode switching matching `Parametric EQ`, `Brightness`, `Character`, `Distance`, `Pre-Delay`, `Stereo Width`, `Ducking` with `DK` meter, `Auto-Gate`, `Freeze`, `Dry` / `Wet` / `Mix`, per-channel participation `Ch 1..N`, presets, live `RTA` spectrum with `Peak Hold` in both `Cue Insert` and `FX Returns`, and natural tail ring-out in `Legacy` and `Sparse Runtime`).

**Transport and UI polish**

- **Resume Selected for Groups:** `Resume Selected` now resumes paused `Group` cues while preserving its single-run continuation suppression.
- **Centered faders and stable layouts:** vertical faders are centered across `I/O Routing`, `Trim`, `Send`, and `FX Returns`, `Post`/`Pre` toggles are centered in `Send`, top-bar `Notes` height stays locked cleanly when selecting events, and transport-bar `MASTER` percentage readout width stays constant from `0%` to `100%`.

### 0.9.27 Beta

**Fade, Pre-Wait / Post-Wait, and Continue control**

- **Cancel pending launches on Fade Out + Stop:** triggering `Fade Out` with `Stop target when fade finished` enabled immediately cancels pending `Pre-Wait` / `Post-Wait` triggers on the target Cue and queued child launches in groups (`Normal`, `Playlist`, `All Cues`, `Timeline`, including nested groups), while already-playing audio continues to fade out smoothly.
- **Pause and resume for Fade In / Fade Out:** `Pause` / `Pause All` and `Resume` / `Resume All` freeze and resume both the Fade Cue state and the live envelope in `Legacy` and `Sparse Runtime` without jumping to the target volume or timing out while paused.
- **Fade separation from Continue chains:** `Fade In` and `Fade Out` modulate volume only on currently playing cues (`Playing` / `FadingIn` / `FadingOut`), do not start or unpause stopped/paused targets on their own, do not suppress the target Cue's `Auto-Continue` / `Auto-Follow` chain, and execute their own `Continue` mode (`Nothing`, `Auto-Continue`, `Auto-Follow`) consistently.
- **Pause and resume for Pre-Wait / Post-Wait:** cues in `Waiting` (`Pre-Wait`) and active `Post-Wait` continuation timers (including `Post-Wait` on `Fade In` / `Fade Out` events with `Auto-Continue`, even when `Post-Wait` exceeds the fade duration) pause on `Pause` / `Pause All` with their table countdown frozen, and resume from the remaining duration on `Resume` / `Resume All` / `GO`.

### 0.9.26 Beta

**Waveform Seek and Playback Fade — Cue position fix**

- Fixed backward Waveform Seek while Playing / Paused: after the first Seek, playback can move to an earlier position without Stop.
- The configured Cue Start is now separate from the initial position of a playback instance. A stored position for a Stopped Cue no longer becomes a new Cue Start or restricts subsequent Seek operations.
- Fade In after starting from a stored position and after each subsequent Seek is evaluated relative to the configured Cue Start and the actual source-media position; the previous Seek position does not become a new envelope origin.
- Fade Out behavior is unchanged.
- The fix has been verified in both Legacy and Sparse.

### 0.9.25 Beta

**Playback Fade — live-editing fix**

- Fixed Playback Fade In / Fade Out duration changes during playback: gain is recalculated from the current position and active envelope without an unexpected audible-level reset.
- Fade Curve changes made during playback are applied at the current position. Legacy and Sparse use the same evaluator.
- Loop-aware boundaries, finite / infinite Loop handling, and the final tail are preserved.

**Waveform Fade Visualization — display fix**

- Fixed the Fade display directly on the Waveform: its visual envelope follows the selected Fade Curve, including the user-defined Custom curve. The previous statement that the Waveform display remained linear was incorrect and has been removed.

**Waveform Seek — transport-state fix**

- Fixed Waveform Seek while Playing / Fading: the active Cue continues from the new position instead of entering Pause.
- Seek while Paused preserves the individual pause; for a Stopped Cue, only the next start position is updated.
- Individual pause and the global Pause All gate are preserved; seeking one Cue must not release the global gate or change the state of other Cues.

**Live Loop Editing**

- Added runtime editing of Loop Enable / Disable, Loop Start, Loop End, and Loop Count for an active Cue without unintended stopping or restarting.
- Finite → Finite preserves the number of completed passes.
- Infinite → Finite starts a new finite count.
- Fade In does not restart on each Loop pass; Fade Out runs after all passes of a finite Loop have completed.

**Live Custom Start / End**

- Added runtime editing of Custom Start / End for an active Cue.
- Moving Custom Start ahead of the playhead does not trigger an automatic Seek; moving it backwards does not rewind the playhead.
- Changing Custom End updates the active completion boundary and Fade Out. If the new boundary is already behind the playhead, the Cue ends at the new boundary.
- Loop Region remains independent of Custom End: earlier passes of a finite Loop run fully, while the final pass may end at Custom End, followed by Fade Out.

**Inspector and interface**

- Added persistent Fade Curve visualization for Playback and Fade In / Fade Out events.
- Built-in curves are read-only; control-point editing is available only for Custom.
- Fade Preview is placed beside its controls when the Inspector is wide enough and moves below them when space is limited.
- Renamed the `Timing & Continue` tab to `Timing & Triggers`; `Time Triggers` are now in this tab, to the right of the Timing & Continue section.
- `Event Target / Content` occupies the former Timing & Continue section area in the main Inspector.

**UI, Sparse, and event-target safety**

- Sparse audio-device selectors in Settings and Cue routing show ASIO devices only and display the `ASIO only` label.
- `None` and `All Active` are separate targets for Play / Stop / Pause / Fade events. New events without a selected target receive `None` and show a red error outline and tooltip; Play with `None` remains an error. Previously saved `None` values migrate to `None`, not `All Active`.
- Paused Cues use a yellow outline and a pause icon to the left of the Cue icon, without a yellow row fill. Event-state outlines use a 2 px stroke.
- Built-in themes use consistent field-border colors; Custom retains user-selected colors. Standard input fields use 1 px internal padding; Daily Local Time and Pitch / Speed Mode use 2 px. I/O Routing and Trim dB fields are centered under their faders with a 2 px margin; bottom-panel elements are vertically aligned.
- Added contrast regression checks for built-in themes against WCAG AA thresholds: 4.5:1 for text and 3:1 for non-text indicators on the tested surfaces, including Liquid Glass variants. Custom remains user-controlled.
- Fixed transparent-color compositing to respect premultiplied alpha.

**Fixes**

- Fixed the Rust warning caused by an unused assignment to `dragging_region_marker` in the Waveform Editor.

All other features described for 0.9.2 Preview are retained and continue to function. This entry records fixes and changes relative to the 0.9.2 Preview release description.

### 0.9.2 Preview

**Playback engines and multichannel audio**

- Added Sparse Runtime as a second production playback engine for Windows ASIO, with a dedicated multichannel PCM playback path.
- Added the Legacy (Rodio) / Sparse Runtime selector. The engine preference is stored separately for the application and each project; a project restores its own selection when reopened.
- Added per-Cue output-device selection in I/O Routing. Cues using Global default follow the application setting, while Cues pinned to an endpoint keep using their own stream when the global device changes.
- Improved coordinated Cue launching, audio-resource handling during repeated starts, and Audio Worker shutdown.
- Added live editing of Playback Fade In / Fade Out and the selected fade curve. Gain is recalculated from the current playback position and the active Cue / Loop-pass boundary; Legacy and Sparse use the same evaluation path.
- Added Waveform Seek during playback. A Playing Cue continues from the new position, a Paused Cue remains paused, and a Stopped Cue only stores the position for its next start. Implemented for Legacy and Sparse.
- During Seek, Fade In retains the elapsed time of the current pass; Fade Out is recalculated from the new position to the active Cue / Loop-pass boundary. The endpoint-wide Pause All gate remains engaged.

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
