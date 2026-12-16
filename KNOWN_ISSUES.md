# TaSQ — известные проблемы и ограничения / Known Issues

## Русская версия

Этот документ содержит известные ограничения TaSQ 0.9.26 Beta. Проверка на отдельных конфигурациях не является гарантией совместимости со всеми аудиоинтерфейсами и драйверами.

### 1. Высокая нагрузка Dante Virtual Soundcard

- В Legacy (Rodio) при пяти и более одновременно звучащих Cue на Dante Virtual Soundcard может возникать замедление воспроизведения и перегрузка аудиоколбэка. В проверенной конфигурации проблема проявлялась при превышении четырёх одновременно звучащих Cue.
- Sparse Runtime прошёл отдельные испытания через DVS ASIO с несколькими одновременно звучащими Cue; в проверенных сценариях замедление не наблюдалось.
- Результаты работы через программный endpoint Dante Virtual Soundcard не подтверждают производительность всей физической Dante-системы и не гарантируют работу на всех ASIO-драйверах. Испытания с физическим Dante-приёмником остаются отдельной проверкой.

Для высокой многоканальной нагрузки на Windows используйте Sparse Runtime с ASIO и заранее проверяйте конфигурацию площадки.

### 2. Ограничения Sparse Runtime

В текущей Windows-версии Sparse Runtime поддерживает только ASIO. Запуск через WASAPI или DirectSound не поддерживается. Автоматического перехода на Legacy при ошибке Sparse нет. Переключение движка доступно только после остановки всех Cue.

### 3. Восстановление аудиоустройств

Восстановление после потери и повторного подключения проверено на отдельных конфигурациях TASCAM US-366 и Dante Virtual Soundcard. Поведение других физических и виртуальных ASIO-драйверов может отличаться. После восстановления endpoint воспроизведение Cue не запускается автоматически повторно.

### 4. Совместимость и синхронизация

- Проверка отдельных аудиоинтерфейсов и драйверов не является гарантией совместимости со всеми устройствами, частотами дискретизации, размерами буфера и схемами маршрутизации. Live Cue Editing также следует предварительно проверять на точной конфигурации площадки.
- Полная синхронизация между независимыми аудиоустройствами с отдельными аппаратными генераторами тактовой частоты пока не реализована. Долговременное совпадение фазы и отсутствие clock drift не гарантируются.
- Текущая Beta-версия предназначена для Windows. macOS-версия не входит в состав выпуска.
- Поддержка до 256 одновременно активных Audio Cue на одном выходном устройстве остаётся целевым показателем проектирования, а не гарантированной возможностью текущей версии.

Список функций, которые ещё не реализованы, приведён в [FEATURES.md](FEATURES.md).

### 5. Как сообщить об ошибке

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

------------------------------------------------------------------------

## English version

This document lists known limitations of TaSQ 0.9.26 Beta. Testing with selected configurations does not guarantee compatibility with every audio interface and driver.

### 1. High Dante Virtual Soundcard load

- With Legacy (Rodio), playback may slow down and the audio callback may become overloaded when five or more Cues are sounding simultaneously through Dante Virtual Soundcard. In the tested configuration, the issue appeared above four simultaneously sounding Cues.
- Sparse Runtime has been tested in selected DVS ASIO scenarios with multiple simultaneous Cues; no slowdown was observed in those scenarios.
- Results obtained through the Dante Virtual Soundcard software endpoint do not validate the complete physical Dante system and do not guarantee operation with every ASIO driver. Testing with a physical Dante receiver remains a separate validation step.

For high multichannel loads on Windows, use Sparse Runtime with ASIO and test the exact venue configuration in advance.

### 2. Sparse Runtime limitations

Sparse Runtime currently supports ASIO only in the Windows build. WASAPI and DirectSound are not supported. Sparse does not automatically fall back to Legacy if initialization fails. The playback engine can be changed only after all Cues have stopped.

### 3. Audio-device recovery

Recovery after device loss and reconnection has been tested with selected TASCAM US-366 and Dante Virtual Soundcard configurations. Behavior may differ with other physical and virtual ASIO drivers. Cue playback does not automatically resume after endpoint recovery.

### 4. Compatibility and synchronization

- Testing selected audio interfaces and drivers does not guarantee compatibility with every device, sample rate, buffer size, or routing configuration. Live Cue Editing should also be tested with the exact configuration intended for the venue.
- Full synchronization between independent audio devices with separate hardware clocks has not yet been implemented. Long-term phase alignment and freedom from clock drift are not guaranteed.
- The current Beta release targets Windows. A macOS version is not included.
- Support for up to 256 simultaneously active Audio Cues on one output device remains a design target, not a guaranteed capability of the current version.

See [FEATURES.md](FEATURES.md) for features that have not yet been implemented.

### 5. How to report an error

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
