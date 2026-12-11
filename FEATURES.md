# TaSQ — возможности и состояние функций

## Русская версия

Этот документ описывает доступные функции и возможности, которые ещё находятся в разработке. Проверка в отдельных конфигурациях не означает гарантированной совместимости со всеми компьютерами и аудиодрайверами.

### Реализовано

**Cue и группы**

- Создание, редактирование и воспроизведение Audio Cue.
- Группы и режимы Normal, Playlist, All Cues и Timeline.
- Auto-Continue и Auto-Follow, включая автоматические цепочки вложенных групп.
- Сохранение проектов и повторное открытие с восстановлением настроек проекта.
- Stop для отдельной Cue и Stop All.

**Аудиовоспроизведение**

- Одновременное воспроизведение нескольких Audio Cue.
- Loop для аудиособытий, Pause / Resume и StopFade.
- Master Volume, Cue Trim, Volume Automation, Speed / Pitch.
- Редактирование Playback Fade In / Fade Out и кривых во время воспроизведения; gain пересчитывается по текущей позиции и актуальной границе Cue / прохода Loop в Legacy и Sparse.
- Изменение маршрутизации и выходных уровней во время воспроизведения.
- Индивидуальный выбор выходного устройства для Audio Cue; Cue с Global default используют устройство приложения, а явно закреплённые Cue работают через выбранный endpoint.
- Выбор Legacy (Rodio) или Sparse Runtime. Настройка движка сохраняется отдельно для приложения и каждого проекта.
- Восстановление аудиоустройств и индикация проблем endpoint в проверенных конфигурациях.

**MIDI и OSC**

- MIDI Output проверен с Allen & Heath dLive S5000 + DM32.
- OSC Output проверен с Resolume Arena.
- MIDI Learn для основных транспортных и навигационных команд.

**Проверенные конфигурации**

В отдельных испытаниях использовались ASIO, WASAPI и DirectSound, а также Focusrite Scarlett 2i2, TASCAM US-4x4, TASCAM US-366, Sound Blaster Omni, Gigaport EX и Dante Virtual Soundcard. Sparse Runtime проверялся через DVS ASIO и TASCAM US-366 ASIO. Это перечень проверенных конфигураций, а не гарантия совместимости со всеми режимами этих устройств.

Длительный тест Loop проведён на TASCAM US-366 ASIO: 12 одновременно звучащих Cue, 48 kHz, буфер 256 frames, около 4 часов 23 минут.

### В разработке и планах

- **Live Cue Editing (оставшаяся часть):** изменение Loop, Loop Region, Loop Count и границ Start / End во время воспроизведения; Seek в Waveform без остановки активной Cue. Редактирование Playback Fade In / Fade Out вынесено в реализованные функции.
- **Native DSP Effects & Routing:** Reverb, Delay, Compressor, Parametric Equalizer, Gate и Limiter; Cue и Master Insert / Send / Return; сохранение хвостов Reverb / Delay после завершения исходной Cue.
- **Generic MIDI Learn / MIDI Map Mode:** назначение MIDI-сообщений на фейдеры, потенциометры, кнопки, команды и параметры эффектов независимо от производителя контроллера.
- **Playlist:** случайный порядок, бесконечный цикл группы и Crossfade между аудиособытиями.
- Undo / Redo.
- Синхронизация между независимыми аудиоустройствами.
- Automatic Silence Trim.
- MIDI Time Code (MTC) Output Cue.
- Экспорт Text Score / Cue Sheet в PDF и DOCX, настройка шаблонов экспорта.
- Интеграция с Windows: открытие `.tsq` двойным щелчком и передача проекта уже запущенному экземпляру.
- Дополнительные улучшения Save as Bundle.

Цель дальнейшего развития движка — поддержка до 256 одновременно звучащих Audio Cue на одном endpoint. Это целевой показатель, а не заявленная возможность текущей Preview-версии.

### Не входит в текущую Preview-версию

- macOS-версия.
- Полная синхронизация независимых аудиоустройств.
- Универсальная гарантия производительности для любого количества Cue и любой Dante / ASIO-конфигурации.
- Перечисленные выше DSP-эффекты, универсальный MIDI Map Mode и функции, отмеченные как находящиеся в разработке.

Подробные ограничения приведены в [KNOWN_ISSUES.md](KNOWN_ISSUES.md).

---

## English version

This document describes available features and capabilities that are still in development. Testing with selected configurations does not guarantee compatibility with every computer or audio driver.

### Implemented

**Cues and groups**

- Create, edit, and play Audio Cues.
- Cue groups and Normal, Playlist, All Cues, and Timeline modes.
- Auto-Continue and Auto-Follow, including automatic sequences in nested groups.
- Save projects and reopen them with project settings restored.
- Stop an individual Cue and Stop All.

**Audio playback**

- Simultaneous playback of multiple Audio Cues.
- Loop for audio events, Pause / Resume, and StopFade.
- Master Volume, Cue Trim, Volume Automation, and Speed / Pitch.
- Live editing of Playback Fade In / Fade Out and fade curves; gain is recalculated from the current playback position and active Cue / Loop-pass boundary in Legacy and Sparse.
- Live routing and output-level changes during playback.
- Per-Cue output-device selection; Cues using Global default follow the application device, while explicitly routed Cues use their selected endpoint.
- Legacy (Rodio) and Sparse Runtime selection. The engine preference is stored separately for the application and each project.
- Audio-device recovery and endpoint issue indication in selected configurations.

**MIDI and OSC**

- MIDI Output tested with Allen & Heath dLive S5000 + DM32.
- OSC Output tested with Resolume Arena.
- MIDI Learn for core transport and navigation commands.

**Tested configurations**

Selected tests used ASIO, WASAPI, and DirectSound, as well as Focusrite Scarlett 2i2, TASCAM US-4x4, TASCAM US-366, Sound Blaster Omni, Gigaport EX, and Dante Virtual Soundcard. Sparse Runtime was tested through DVS ASIO and TASCAM US-366 ASIO. This is a list of tested configurations, not a compatibility guarantee for every mode of these devices.

A long-duration Loop test used TASCAM US-366 ASIO: 12 simultaneously sounding Cues, 48 kHz, a 256-frame buffer, and approximately 4 hours 23 minutes.

### In development and planned

- **Live Cue Editing (remaining scope):** change Loop, Loop Region, Loop Count, and Start / End boundaries during playback; seek in Waveform without stopping the active Cue. Playback Fade In / Fade Out editing is listed under implemented features.
- **Native DSP Effects & Routing:** Reverb, Delay, Compressor, Parametric Equalizer, Gate, and Limiter; Cue and Master Insert / Send / Return; Reverb / Delay tails that continue after the source Cue ends.
- **Generic MIDI Learn / MIDI Map Mode:** map MIDI messages to faders, knobs, buttons, commands, and effect parameters, independently of controller brand.
- **Playlist:** random playback order, infinite group loop, and crossfade between audio events.
- Undo / Redo.
- Synchronization between independent audio devices.
- Automatic Silence Trim.
- MIDI Time Code (MTC) Output Cue.
- Text Score / Cue Sheet export to PDF and DOCX, with editable export templates.
- Windows integration: open `.tsq` files by double-clicking and pass projects to an already running instance.
- Further Save as Bundle improvements.

A long-term engine target is support for up to 256 simultaneously sounding Audio Cues on one endpoint. This is a development target, not a capability claimed for the current Preview version.

### Not included in the current Preview version

- macOS version.
- Full synchronization between independent audio devices.
- A universal performance guarantee for any number of Cues or any Dante / ASIO configuration.
- The DSP effects, generic MIDI Map Mode, and other features listed above as in development.

See [KNOWN_ISSUES.md](KNOWN_ISSUES.md) for detailed limitations.
