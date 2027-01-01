# memsave — личный архив картинок и мемов

Self-hosted архив изображений: вставка из буфера обмена, drag-and-drop, PWA Share Target,
расширение Chrome, Android-приложение и ссылки с превью. Каждая картинка быстро сохраняется на
диск, а AI размечает её в фоне: категория, теги, описание и текст с картинки. Поиск — гибридный:
FTS5 + локальные мультиязычные эмбеддинги.

Сервер написан на Rust (axum + rusqlite), сайт — vanilla JS PWA без сборки, приложение — Kotlin.
Админки нет: только файл базы, папки с картинками и CLI-бэкап.

<p align="center">
  <img src="docs/screenshot.png" width="960" alt="memsave: галерея с абстрактными картинками, AI-тегами и относительным временем">
</p>

## Возможности

- **Быстрое сохранение**: `POST /api/images` принимает сырые байты, считает SHA-256, пишет
  файл и отвечает сразу; AI работает в фоновой очереди.
- **Буфер обмена, drag-and-drop, выбор файла** — базовый сценарий на компьютере.
- **PWA**: установка как приложение, `share_target` с файлами и ссылками.
- **Android**: минимальное приложение на Kotlin (Views + платформенные API), APK ≤ 1 МБ,
  самообновление с GitHub Releases.
- **Ссылки**: сервер достаёт картинку из OpenGraph/Twitter Card/JSON-LD, как это делают
  Slack, Telegram и X. Если картинки нет — запись не создаётся.
- **Chrome MV3**: пункт «Отправить в memsave» в контекстном меню на картинке.
- **AI-разметка**: категория, 3–6 русских тегов, короткое описание, весь видимый текст.
- **Поиск**: FTS5/BM25 + fastembed (ONNX Runtime) + RRF; фильтр по тегу; состояние в URL.
- **Дедупликация** по SHA-256; HEIC/HEIF и старые форматы конвертируются для браузера.
- **Без админки**: SQLite-база и папки; инкрементальный zip-бэкап из командной строки.
- **Docker + sitehub**: готовый фрагмент Traefik и обновление с откатом.

## Как это работает

```
браузер / PWA / extension
        │  сырые байты             │  ссылка
        ▼                          ▼
  POST /api/images           POST /api/links
        │                          │
        └──────────────┬───────────┘
                       ▼
              SQLite + data/images
                       │
             очередь jobs (SQLite)
          ┌────────────┼─────────────┐
          ▼            ▼             ▼
      prepare       recognize       embed
   HEIC→JPEG,     vision API      fastembed
   thumbnail      теги + текст    вектор в SQLite
```

Ответ на сохранение не ждёт AI. `prepare` и `recognize` — отдельные воркеры; vision-запросы
не наслаиваются, а ретраи идут с backoff. После рестарта незавершённые задачи возвращаются в
очередь, а не теряются.

## Быстрый старт

Нужен Rust 1.82+.

```bash
cargo build --workspace --release
cp .env.example .env
# впишите MEMSAVE_VISION_API_KEY (OpenRouter или другой OpenAI-compatible endpoint)
./target/release/memsave init
./target/release/memsave serve
```

Сайт: `http://127.0.0.1:8780`.

Без ключа AI сервис всё равно работает: картинки сохраняются, но остаются без тегов
(в лайтбоксе можно нажать «Повторить AI», когда ключ появится).

### Переменные окружения

Основные (`MEMSAVE_*`):

| Переменная | По умолчанию | Назначение |
|---|---|---|
| `MEMSAVE_DATA_DIR` | `./data` | база, картинки, thumbnails, модели, бэкапы |
| `MEMSAVE_VISION_API_KEY` | пусто | ключ vision-провайдера |
| `MEMSAVE_VISION_MODEL` | `deepseek/deepseek-v4.1-flash` | модель |
| `MEMSAVE_VISION_BASE_URL` | `https://openrouter.ai/api/v1` | OpenAI-compatible endpoint |
| `MEMSAVE_VISION_TIMEOUT` | `60` | таймаут vision-запроса, секунды |
| `MEMSAVE_VISION_RETRIES` | `5` | максимум попыток |
| `MEMSAVE_MAX_UPLOAD_MB` | `20` | максимум сырого файла |
| `MEMSAVE_LINK_MAX_IMAGE_MB` | `20` | максимум картинки из ссылки |
| `MEMSAVE_X_FALLBACK` | `1` | fallback X через публичный `api.fxtwitter.com` |
| `MEMSAVE_JOBS` | `1` | `0` отключает фоновые воркеры (тесты) |
| `MEMSAVE_EMBEDDING_MODEL` | `sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2` | локальная модель эмбеддингов |
| `MEMSAVE_SEMANTIC_MIN_SCORE` | `0.18` | минимальная cosine-близость для векторной выдачи |
| `MEMSAVE_PORT` | `8780` | host-порт Docker Compose |
| `MEMSAVE_BIND_ADDR` | `10.77.77.21` | VPN-адрес для sitehub |
| `MEMSAVE_HOST_DATA_DIR` | `./data` | host-папка данных Docker |
| `MEMSAVE_REPO_URL` | `https://github.com/northis/memsave` | база для ссылок версии/коммита |

`HOST` и `PORT` задают адрес сервера.

Первый запуск эмбеддингов скачивает модель (~240 МБ) в `data/models`; дальше поиск работает
локально. В Docker папка `data` — volume, поэтому модель скачивается один раз.

## Использование

### Компьютер

- `Ctrl+V` на странице — вставить картинку из буфера.
- Перетащить файл в окно.
- Кнопка `+` — выбрать файлы.
- Если вставить ссылку текстом, memsave попробует достать из неё картинку.

### Телефон и PWA

1. Откройте сайт в Chrome Android.
2. Меню → «Установить приложение».
3. В системном меню «Поделиться» появится memsave: можно отправить картинку или ссылку.

### Android-приложение

`android/` — Kotlin-приложение без AndroidX и Compose: платформенные API, `HttpURLConnection`,
`org.json`, R8 и `shrinkResources`, поэтому APK укладывается в 1 МБ.

```bash
cd android
./gradlew assembleRelease
```

Сборка в CI: `lintDebug testDebugUnitTest assembleDebug assembleRelease` и гейт размера APK.
Приложение само обновляется с GitHub Releases (ассет `memsave-android.apk`).

### Ссылки

`POST /api/links` ставит задачу и сразу возвращает `job_id`. Воркер:

- скачивает страницу с браузерным User-Agent;
- читает `og:image`, `twitter:image`, `link rel=image_src`, JSON-LD;
- при отсутствии — повторяет запрос с ботом-User-Agent;
- для X/Twitter сначала читает публичный embed-syndication; если X не отвечает — пробует
  публичный `api.fxtwitter.com` (отключается `MEMSAVE_X_FALLBACK=0`), затем `og:image` и oEmbed;
- скачивает первую валидную картинку с `Referer` страницы;
- блокирует private/loopback/link-local адреса, ограничивает редиректы, размер и время.

Если картинки нет, задача завершается ошибкой, а в архиве ничего не появляется.

### Chrome extension

```text
chrome://extensions/ → Режим разработчика → Загрузить распакованное → extension/
```

В настройках расширения укажите адрес сервера, сохраните (это запросит доступ к домену) и,
если нужно, разрешите доступ к сайтам картинок. При правом клике на картинке появится
«Отправить в memsave». Если сайт не отдаёт файл расширению, запрос уходит на серверный
link-preview fallback.

### Теги и поиск

- Под картинкой: категория и 2 тега (остальные — по `+N` или в лайтбоксе).
- Клик по тегу → `?tag=...`, отдельная выборка; работает вместе с поиском.
- Поиск: FTS5 по описанию/тексту/тегам + векторная близость; результаты объединяются RRF.
  Если эмбеддингов ещё нет, показывается текстовый поиск.
- `?sort=new|old`, `?q=...`, `?tag=...`, `?image=<id>` — всё отражается в URL и работает
  с кнопкой «Назад».

## Данные и бэкап

```text
data/
  memsave.db        SQLite (WAL)
  images/           оригиналы и JPEG-копии HEIC
  thumbs/           WebP-миниатюры
  backups/          zip-бэкапы
  models/           скачанная модель эмбеддингов
```

Инкрементальный бэкап:

```bash
memsave backup
memsave backup --full
```

В Docker базу нужно бэкапить **внутри контейнера**, чтобы не читать WAL через bind mount:

```bash
docker compose exec memsave /app/memsave backup
```

Zip содержит `memsave.db` и изменённые файлы `images/` и `thumbs/`. Состояние последнего
бэкапа лежит в `backups/backup_state.json`. Если не изменилось ничего — ни файлы, ни база, —
zip не пишется и состояние остаётся на прошлом прогоне. Для восстановления распакуйте zip в
`data/` и перезапустите сервис.

Другие команды:

```bash
memsave init            # создать БД и папки
memsave serve           # сайт
memsave reindex         # пересчитать эмбеддинги
memsave reindex --full  # пересчитать всё
memsave retry-failed    # вернуть в очередь картинки с ошибкой AI
memsave stats           # статистика
memsave version         # версия и коммит
```

## Docker

```bash
cp .env.example .env
docker compose -f deploy/docker/docker-compose.yml up -d
docker compose -f deploy/docker/docker-compose.yml ps
docker compose -f deploy/docker/docker-compose.yml logs -f memsave
```

Образ собирается из `deploy/docker/Dockerfile` (multi-stage: `rust:1-bookworm` →
`debian:bookworm-slim`). Сервис публикуется на `127.0.0.1:8780` и на
`${MEMSAVE_BIND_ADDR}:8780` (по умолчанию `10.77.77.21` — для sitehub через SoftEther VPN).
Админского порта нет.

## Linux без Docker

```bash
curl -fsSL https://github.com/northis/memsave/releases/latest/download/install.sh | sh
```

`deploy/install.sh` качает статический musl-бинарник (`x86_64`/`aarch64`) в `~/.local/bin`.
Запуск: `memsave initialize` → `memsave serve`.

## sitehub и Cloudflare Access

1. На Ubuntu-хосте добавьте `deploy/sitehub/memsave.yml` в `traefik/dynamic/vpn-sites.yml`,
   заменив домен и VPN-адрес.
2. В Cloudflare Access создайте Bypass-политику для PWA-путей:
   `/manifest.webmanifest`, `/static/favicon.svg`, `/static/icons/*`.
3. Проверьте:

```bash
curl -s -o /dev/null -w '%{http_code}\n' https://memsave.<домен>/manifest.webmanifest
curl -s -o /dev/null -w '%{http_code}\n' https://memsave.<домен>/static/icons/icon-192.png
```

Traefik-фрагмент содержит два router'а: основной с `cf-access-verify@file` и `memsave-pwa`
без проверки JWT для manifest/icons. sitehub должен иметь `CF_ACCESS_VERIFY_GLOBAL=false`.

## Версии и релизы

Единый источник версии — `Cargo.toml` (`[workspace.package].version`). CI на push в master
поднимает версию, ставит тег `vX.Y.Z`, собирает бинарники, APK и multi-arch образ
`ghcr.io/northis/memsave`, и создаёт релиз из `RELEASE_NOTES.md`.

## Тесты

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
node --check static/app.js
node --check static/sw.js
```

Тесты офлайн: временный `MEMSAVE_DATA_DIR`, `MEMSAVE_JOBS=0`, подменённый vision-hook и
локальные HTML-фикстуры. Реальные AI-ключи и Docker в тестах не нужны.

## Ограничения и заметки

- Vision-модель получает уменьшенную JPEG-копию (до 1536 px).
- Локального OCR нет: текст извлекает vision-модель.
- Поддерживаются JPEG, PNG, WebP, GIF, HEIC/HEIF, AVIF, BMP, TIFF; SVG отклоняется.
- Ссылки ограничены http/https и портами 80/443; приватные адреса блокируются.
- Сервис не содержит собственной авторизации: внешний вход — Cloudflare Access через sitehub.

## Структура

| Путь | Что там |
|---|---|
| `crates/core/` | библиотека: конфиг, БД, медиа, AI, очередь, поиск, бэкап, buildinfo |
| `crates/server/` | axum-приложение и статика (vanilla JS/CSS, PWA) |
| `crates/cli/` | CLI-бинарь `memsave` |
| `static/` | PWA-оболочка |
| `android/` | Kotlin-приложение |
| `deploy/docker/` | Dockerfile и docker-compose |
| `deploy/install.sh` | установщик для Linux |
| `deploy/sitehub/memsave.yml` | фрагмент Traefik |
| `extension/` | Chrome MV3 |
| `.env.example` | шаблон конфигурации |
