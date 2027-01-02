<p align="center">
  <img src="static/favicon.svg" width="96" alt="memsave" />
</p>

<h1 align="center">memsave</h1>

<p align="center">
  Личный архив картинок с AI-тегами: сохраняйте откуда угодно, ищите словами.
</p>

<p align="center">
  <a href="README.md">English</a> | <b>Русский</b>
</p>

<p align="center">
  <a href="https://github.com/northis/memsave/releases/latest"><img src="https://img.shields.io/github/v/release/northis/memsave?label=release&color=7c3aed" alt="Последний релиз" /></a>
  <a href="https://github.com/northis/memsave/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/northis/memsave/ci.yml?branch=master&label=CI" alt="Статус CI" /></a>
  <a href="https://github.com/northis/memsave/releases/latest/download/memsave-android.apk"><img src="https://img.shields.io/badge/android-apk-facc15?labelColor=2e1065" alt="Скачать Android-приложение" /></a>
  <a href="https://ghcr.io/northis/memsave"><img src="https://img.shields.io/badge/ghcr.io-memsave-2496ed?labelColor=2e1065" alt="Docker-образ" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/northis/memsave?color=7c3aed" alt="Лицензия: MIT" /></a>
</p>

memsave сохраняет картинки, которые вы вставили, перетащили, отправили из меню
«Поделиться» или взяли из ссылки. Сервер — один бинарник на Rust (или один
контейнер) рядом с файлом SQLite и двумя папками. Аккаунта и админки нет: сайт
закрыт Cloudflare Access перед sitehub.

## Возможности

- Сохранение: `Ctrl+V`, drag-and-drop, выбор файла, Share Target в **PWA**,
  расширение Chrome, приложение **Android** или ссылка.
- AI-разметка в фоне: категория, 3–6 русских тегов, короткое описание и текст с
  картинки.
- Поиск: FTS5/BM25 плюс локальные мультиязычные эмбеддинги, объединённые RRF.
  Теги, сортировка и открытая картинка живут в URL.
- Дедупликация по SHA-256; HEIC/HEIF и старые форматы получают браузерную
  JPEG-копию.
- Инкрементальные ZIP-бэкапы из командной строки; админского порта нет.

## Быстрый старт

Нужен Rust 1.82+ (или Docker). Результат — сайт на `http://127.0.0.1:8780`.

```bash
cargo build --workspace --release
cp .env.example .env          # впишите MEMSAVE_VISION_API_KEY
./target/release/memsave init
./target/release/memsave serve
```

Без ключа архив всё равно работает: картинки сохраняются и остаются без тегов,
пока вы не нажмёте «Повторить AI» в лайтбоксе.

### Linux

```bash
curl -fsSL https://github.com/northis/memsave/releases/latest/download/install.sh | sh
curl -fsSL https://github.com/northis/memsave/releases/latest/download/host.sh -o host.sh
sh host.sh init
memsave start
```

`install.sh` кладёт `memsave-server` в `~/.local/bin`; `host.sh` управляет
Docker-контейнером (`init`, `start`, `stop`, `restart`, `status`, `update`,
`uninstall`) и ставит себя как `~/.local/bin/memsave`, добавляя эту папку в PATH.
Бинарник линкуется с glibc 2.38+: у ONNX Runtime нет сборки под musl.

### Секреты

`init` спрашивает каждую настройку (порт, папка данных, модель, base URL,
VPN-адрес, тег) с текущим значением и vision-ключ без отображения ввода. На
Windows ключ хранится зашифрованным (DPAPI) как `dpapi:...` в `.env`; на Linux он
уходит в keyring (`secret-tool`) или, без libsecret, остаётся в `.env` с правами
`0600`. Хост расшифровывает его в отдельный файл, который Docker монтирует как
secret: открытого ключа нет ни в `docker inspect`, ни в compose.

### Windows

Нужны Windows 10/11 и Docker Desktop. Скрипт держит свои файлы в
`%LOCALAPPDATA%\memsave` и управляет контейнером через `docker compose`:

```powershell
iwr -useb https://github.com/northis/memsave/releases/latest/download/install.ps1 -OutFile install.ps1
.\install.ps1 init
memsave start
```

`init` спрашивает каждую настройку (порт, папка данных, модель, base URL,
VPN-адрес, тег) с текущим значением и vision-ключ без отображения ввода, пишет
`docker-compose.yml` и `.env`, ставит команду `memsave` в
`%LOCALAPPDATA%\memsave\bin` и добавляет её в пользовательский PATH. Команды:
`init`, `start`, `stop`, `restart`, `status`, `update`, `uninstall`. `update`
тянет новый образ и откатывается, если health check не прошёл; `uninstall`
сохраняет папку данных, если не передан `-RemoveData`, и убирает команду из PATH.

### Android

Скачайте [`memsave-android.apk`](https://github.com/northis/memsave/releases/latest/download/memsave-android.apk)
и один раз укажите адрес сервера. Приложение показывает галерею, ищет, загружает
выбранные картинки и сохраняет присланные ссылки; обновляется с GitHub Releases.
APK меньше 1 МБ.

## Настройка

| Переменная | По умолчанию | Назначение |
|---|---|---|
| `MEMSAVE_DATA_DIR` | `./data` | база, картинки, thumbs, модели, бэкапы |
| `MEMSAVE_VISION_API_KEY` | пусто | ключ vision-провайдера |
| `MEMSAVE_VISION_MODEL` | `deepseek/deepseek-v4.1-flash` | модель |
| `MEMSAVE_VISION_BASE_URL` | `https://openrouter.ai/api/v1` | OpenAI-compatible endpoint |
| `MEMSAVE_VISION_TIMEOUT` | `60` | таймаут vision-запроса, секунды |
| `MEMSAVE_VISION_RETRIES` | `5` | максимум попыток |
| `MEMSAVE_MAX_UPLOAD_MB` | `20` | максимум сырого файла |
| `MEMSAVE_LINK_MAX_IMAGE_MB` | `20` | максимум картинки из ссылки |
| `MEMSAVE_X_FALLBACK` | `1` | fallback X через `api.fxtwitter.com` |
| `MEMSAVE_JOBS` | `1` | `0` отключает фоновых воркеров (тесты) |
| `MEMSAVE_EMBEDDING_MODEL` | `sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2` | модель эмбеддингов |
| `MEMSAVE_SEMANTIC_MIN_SCORE` | `0.18` | минимальная cosine-близость для векторной выдачи |
| `HOST`, `PORT` | `0.0.0.0`, `8780` | адрес сервера |

Первый запуск эмбеддингов качает модель (~240 МБ) в `data/models`; дальше поиск
локальный.

## Как это работает

`POST /api/images` пишет байты, считает SHA-256 и отвечает сразу. Долговечная
таблица `jobs` в SQLite кормит четыре воркера: `prepare` (миниатюра, HEIC→JPEG),
`recognize` (vision API), `embed` (вектор для поиска) и `fetch_link`. Vision-запросы
не наслаиваются, ретраи идут с backoff, а незавершённые задачи возвращаются в
очередь после рестарта. Ссылка без картинки-превью запись не создаёт.

## Ссылки

Воркер `fetch_link` читает OpenGraph, Twitter Card, `link rel=image_src` и
JSON-LD; для X/Twitter сначала пробует публичный embed-payload (в нём есть
оригинальный URL фото и выбранный `/photo/N`), потом `api.fxtwitter.com`, потом
`og:image` и oEmbed. Каждый URL — страница, каждый редирект и каждая картинка —
проходит через SSRF-границу: только http/https, порты 80/443, никаких private,
loopback и link-local адресов.

## Бэкапы

```bash
memsave backup [--full]
```

Zip содержит `memsave.db` (онлайн-снимок SQLite) и изменившиеся `images/` и
`thumbs/`; состояние лежит в `backups/backup_state.json`, а неизменившийся архив
пропускается. В Docker запускайте внутри контейнера:

```bash
docker compose -f deploy/docker/docker-compose.yml exec memsave /app/memsave backup
```

## Docker

```bash
cp .env.example .env
docker compose -f deploy/docker/docker-compose.yml up -d
```

Сервис публикуется на `127.0.0.1:8780` и `${MEMSAVE_BIND_ADDR}:8780` (по
умолчанию `10.77.77.21` для sitehub через SoftEther VPN). Образ multi-arch
(amd64, arm64) на `ghcr.io/northis/memsave`.

## sitehub и Cloudflare Access

Добавьте `deploy/sitehub/memsave.yml` в `traefik/dynamic/vpn-sites.yml`, затем
создайте Bypass в Cloudflare Access для `/manifest.webmanifest`,
`/static/favicon.svg` и `/static/icons/*` и поставьте `CF_ACCESS_VERIFY_GLOBAL=false`
в sitehub. Во фрагменте два роутера: защищённый и `memsave-pwa` без проверки
JWT, потому что установщик WebAPK скачивает manifest и иконки без сессии.

## Ограничения

- Vision-модель получает уменьшенную JPEG-копию (до 1536 px); локального OCR нет.
- Поддерживаются JPEG, PNG, WebP, GIF, HEIC/HEIF, AVIF, BMP и TIFF; SVG
  отклоняется.
- Лайков и рейтингов нет: только удаление и повтор AI.
- Своей авторизации у сервиса нет; доступ — через Cloudflare Access.

## Тесты

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

Тесты офлайн: временная папка данных, `MEMSAVE_JOBS=0`, подменённый vision-hook и
локальные HTML-фикстуры. Ключи и Docker не нужны.
