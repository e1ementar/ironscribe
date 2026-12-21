#!/usr/bin/env python3
"""Deterministic static site, SEO, and GEO generator for Ironscribe.

Generates:
  - site/index.html (EN)
  - site/ru/index.html (RU)
  - site/404.html
  - site/sitemap.xml
  - site/llms.txt
  - site/index.md
  - site/ru/index.md

Run `python3 scripts/build-site.py --check` in CI to verify zero drift and
version/date sync against CHANGELOG.md.
"""

from __future__ import annotations

import argparse
import html
import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
SITE = ROOT / "site"

VERSION = "0.14.3"
RELEASE_DATE = "2026-12-21"
BASE_URL = "https://websanya.github.io/ironscribe"
REPO_URL = "https://github.com/websanya/ironscribe"
PERSON_ID = "https://websanya.ru/#/schema/person/d2396e7429f1981ab0b746873ae3a117"

CSP = (
    "default-src 'self'; "
    "script-src 'self'; "
    "style-src 'self'; "
    "font-src 'self'; "
    "img-src 'self' data:; "
    "object-src 'none'; "
    "base-uri 'self'; "
    "form-action 'none';"
)

CONTENT = {
    "en": {
        "lang": "en",
        "locale": "en_US",
        "locale_alt": "ru_RU",
        "asset_base": "",
        "canonical": f"{BASE_URL}/",
        "alt_url": f"{BASE_URL}/ru/",
        "md_url": f"{BASE_URL}/index.md",
        "og_image": f"{BASE_URL}/og-image.png",
        "og_alt": "Ironscribe open-source Rust AI Dungeon Master for D&D 5e in Telegram",
        "title": "Ironscribe, Open-Source Rust AI Dungeon Master for Telegram",
        "title_clean": "Ironscribe, open-source Rust AI Dungeon Master for Telegram",
        "description": (
            "Self-hosted D&D 5e AI Dungeon Master bot in Rust for Telegram groups. "
            "Deterministic CSPRNG dice, async turns, SQLite or Postgres 19, and PNG battlemaps."
        ),
        "skip": "Skip to content",
        "nav_features": "Features",
        "nav_turn": "Turn loop",
        "nav_install": "Install",
        "nav_faq": "FAQ",
        "nav_github": "GitHub",
        "theme_label": "Theme",
        "eyebrow": f"v{VERSION} · Rust 2024 · MIT / Apache-2.0",
        "h1": "Honest dice and calm turn windows for Telegram D&D",
        "lead": (
            "Ironscribe splits tabletop play cleanly. An OpenAI-compatible LLM narrates scenes, "
            "while a deterministic Rust engine owns CSPRNG rolls, deadlines, character sheets, "
            "and 2D PNG battlemaps."
        ),
        "cta_primary": "Deploy with Docker",
        "cta_secondary": "View source on GitHub",
        "pills": ["Rust + SQLite / Postgres 19", "Rules-Lite & SRD 2024", "Group Privacy ON"],
        "hero_alt": "Iron-bound leather grimoire, parchment map, iron d20 dice, and brass quill on a dark oak table",
        "features_h2": "Built for real group chats, not fragile chat demos",
        "features_intro": (
            "Most AI RPG bots either interrupt every casual message or stall forever when one player gets busy. "
            "Ironscribe treats async pacing and verifiable math as first-class constraints."
        ),
        "cards": [
            (
                "Deterministic Rust dice and combat",
                "Formulas like 2d20kh1+5 roll through a local CSPRNG with anti-DoS caps. Enemies from a 10-monster SRD bestiary strike hero AC, and two-phase bosses telegraph save attacks.",
            ),
            (
                "Stakes before you roll",
                "Reply to a scene (or write directly in DMs) to see intent, modifier breakdown, DC, failure cost, and an optional safe no-roll path. Natural 20 grants Inspiration.",
            ),
            (
                "Class kits, rest, and 3-act arcs",
                "Fighter, Rogue, Cleric, and Wizard get ability buttons and spell slots (●●○) in /hero, plus /rest trade-offs and level 1-3 perks across Oneshot, Evening, and Saga formats.",
            ),
            (
                "Bot API 10.5 UX and calm windows",
                "Compact single-card turns (/brief) with paginated turn details, ephemeral group /hero cards, non-leaking DM secrets, opt-in /tags, 2h/12h/24h windows, and /pause catch-ups.",
            ),
            (
                "Pure-Rust PNG battlemaps",
                "The dnd-map crate computes 5e distances, line of sight, cover, and AoE templates, then sends crisp PNG maps via /map.",
            ),
            (
                "Epistemic memory and sheet import",
                "Summaries separate pinned clues, facts, and hypotheses, alongside scene tracks, faction standing, and Foundry or D&D Beyond JSON import.",
            ),
        ],
        "turn_h2": "How one async turn plays out",
        "turn_intro": (
            "Telegram Group Privacy stays enabled. Players talk freely in the group without triggering the bot, "
            "then reply directly to the scene post when ready to commit an action."
        ),
        "chat_steps": [
            (
                "Ironscribe · Opening scene",
                "Scene: The Broken Oar Tavern entrance. Rain hammers the harbor quarter while locals whisper about missing guild apprentices. What do you do?",
            ),
            (
                "Player reply -> Stakes card (edited in place if you edit your reply)",
                "Check: Dexterity (Thieves' Tools), Formula: 1d20+3, DC 14. Failure cost: the pick snaps loudly and alerts the tavern watch.",
            ),
            (
                "Ironscribe · Deterministic roll & resolution",
                "Roll: 1d20 [15] + 3 = 18. You slip the latch open silently and spot a servant with a seven-feathered raven tattoo. Episode #1 summary saved (/summary).",
            ),
        ],
        "map_alt": "Starter tactical 12x10 tavern battlemap rendered in PNG by dnd-map with walls, door, tables, water, and hero/goblin tokens",
        "map_caption": (
            "Real output from dnd-map (tiny-skia 0.12, 3.8 KB PNG). Built-in 3x5 bitmap labels (A-L, 1-10) "
            "need zero external font files."
        ),
        "compare_h2": "What ships in v0.13 and what stays out",
        "compare_intro": (
            "Clear scope beats vague roadmaps. Below is what is tested in CI and live Telegram, and what is intentionally deferred."
        ),
        "compare_rows": [
            ("Storage backends", "SQLite (dual-pool WAL + FTS5) and PostgreSQL 19 (JSONB + GIN)", "Atomic turn commits + CI tests"),
            ("Combat, classes & formats", "10-monster SRD bestiary, 2-phase bosses, class abilities, spell slots, /rest, 1-3 act modes, levels 1-3", "CC-BY-4.0 SRD only"),
            ("Telegram Bot API 10.5", "Compact turns (/brief) & details viewer, styled/disabled buttons, ephemeral /hero & DM secrets, /tags, Forum Topics, DM play, /cleanup", "Group Privacy ON; /tags needs tag right"),
            ("LLM & observability", "OpenAI-compatible APIs (Google AI Studio (Gemini), OpenRouter, Ollama), OpenMetrics, Loki JSON + Tempo traces", "Fail-closed /admin/stats"),
            ("Security & optional billing", "DNS/host SSRF guard, private-DM /byok (XChaCha20-Poly1305, off by default), optional Stars XTR (off by default), forbid(unsafe_code)", "Cargo Deny, Trivy, Hadolint"),
            ("Not in v0.13", "Telegram Mini App UI, voice-to-text, live chat image generation", "Intentionally deferred"),
        ],
        "install_h2": "Run your own instance in two minutes",
        "install_intro": (
            "No external runtime dependencies. Use Docker Compose with SQLite or PostgreSQL 19, or compile the single Rust binary."
        ),
        "tab_sqlite": "Docker (SQLite)",
        "tab_postgres": "Docker (Postgres 19)",
        "tab_source": "From source",
        "copy_label": "Copy",
        "copied_label": "Copied",
        "code_sqlite": (
            "git clone https://github.com/websanya/ironscribe.git\n"
            "cd ironscribe\n"
            "cp .env.example .env\n"
            "# Set TELEGRAM_BOT_TOKEN, LLM_BASE_URL, LLM_API_KEY, LLM_MODEL_DM\n"
            "docker compose --profile sqlite up -d"
        ),
        "code_postgres": (
            "git clone https://github.com/websanya/ironscribe.git\n"
            "cd ironscribe\n"
            "cp .env.example .env\n"
            "# Set POSTGRES_PASSWORD, TELEGRAM_BOT_TOKEN, and LLM_* variables\n"
            "docker compose --profile postgres up -d"
        ),
        "code_source": (
            "cargo build --release --locked -p dnd-app\n"
            "set -a && source .env && set +a\n"
            "./target/release/ironscribe"
        ),
        "faq_h2": "Questions",
        "faqs": [
            (
                "Does Ironscribe read every message in my Telegram group?",
                "No. Keep BotFather Group Privacy enabled. The bot only receives slash commands, button clicks, and direct replies to its own messages.",
            ),
            (
                "Can the AI fudge dice rolls or ignore character HP?",
                "No. Dice expressions are parsed and rolled in Rust, and HP or item changes pass through clamped engine tools.",
            ),
            (
                "Which LLM providers work out of the box?",
                "Any OpenAI-compatible Chat Completions API with tool calling, including OpenRouter, Google AI Studio, OpenAI, and local Ollama or vLLM (with LLM_ALLOW_PRIVATE_URLS=true).",
            ),
            (
                "What happens if a friend disappears for two days?",
                "The turn window closes on its deadline without punishing the absent hero. When they return, /resume gives a short catch-up.",
            ),
        ],
        "footer_note": f"Ironscribe v{VERSION} by Alexander Goncharov (websanya). Dual-licensed MIT / Apache-2.0.",
        "footer_links": [
            ("GitHub", REPO_URL),
            ("README (EN)", f"{REPO_URL}/blob/main/README.md"),
            ("Changelog", f"{REPO_URL}/blob/main/CHANGELOG.md"),
            ("llms.txt", f"{BASE_URL}/llms.txt"),
            ("Markdown mirror", f"{BASE_URL}/index.md"),
            ("websanya.ru", "https://websanya.ru/"),
        ],
    },
    "ru": {
        "lang": "ru",
        "locale": "ru_RU",
        "locale_alt": "en_US",
        "asset_base": "../",
        "canonical": f"{BASE_URL}/ru/",
        "alt_url": f"{BASE_URL}/",
        "md_url": f"{BASE_URL}/ru/index.md",
        "og_image": f"{BASE_URL}/og-image-ru.png",
        "og_alt": "Ironscribe открытый ИИ-мастер для D&D 5e в Telegram на Rust",
        "title": "Ironscribe, открытый ИИ-мастер для D&D 5e в Telegram на Rust",
        "title_clean": "Ironscribe, открытый ИИ-мастер для D&D 5e в Telegram на Rust",
        "description": (
            "Открытый ИИ-мастер для асинхронных партий D&D 5e в группах Telegram на Rust. "
            "Честные кубы CSPRNG, асинхронные ходы, SQLite или Postgres 19 и PNG-карты боя."
        ),
        "skip": "Перейти к содержимому",
        "nav_features": "Возможности",
        "nav_turn": "Ход игры",
        "nav_install": "Запуск",
        "nav_faq": "Вопросы",
        "nav_github": "GitHub",
        "theme_label": "Тема",
        "eyebrow": f"v{VERSION} · Rust 2024 · MIT / Apache-2.0",
        "h1": "Честные кубы и спокойный ритм D&D в чате Telegram",
        "lead": (
            "Ironscribe четко разделяет роли. Языковая модель описывает сцены, "
            "а детерминированный движок на Rust считает броски CSPRNG, сроки ходов, "
            "листы персонажей и рендерит 2D-карты боя в PNG."
        ),
        "cta_primary": "Запустить в Docker",
        "cta_secondary": "Исходный код на GitHub",
        "pills": ["Rust + SQLite / Postgres 19", "Rules-Lite и SRD 2024", "Group Privacy ВКЛ"],
        "hero_alt": "Кожаный гримуар в железном переплете, пергаментная карта, железные кубики d20 и перо на дубовом столе",
        "features_h2": "Спроектирован для живых групп, а не хрупких демо",
        "features_intro": (
            "Обычные ролевые боты либо отвечают на каждую реплику во флуде, либо бесконечно ждут одного занятого игрока. "
            "Здесь асинхронный ритм и проверяемая математика заложены в архитектуру."
        ),
        "cards": [
            (
                "Детерминированные кубы и бой",
                "Формулы вроде 2d20kh1+5 бросаются локальным CSPRNG с анти-DoS лимитами. Враги из 10 монстров SRD бьют по AC героя, а двухфазные боссы заранее объявляют удар на спасбросок.",
            ),
            (
                "Ставки до броска",
                "Ответьте реплаем на сцену (или напишите прямо в ЛС), чтобы увидеть намерение, модификаторы героя, DC, цену провала и безопасный вариант без броска. Натуральная 20 дает вдохновение.",
            ),
            (
                "Классы, привалы и 3 акта",
                "У воина, плута, жреца и мага есть кнопки способностей и ячейки заклинаний (●●○) в /hero, привалы /rest со шкалой угрозы и прокачка 1-3 уровня в «Вылазке», «Вечере» и «Саге».",
            ),
            (
                "Bot API 10.5 и ритм ходов",
                "Компактная подача хода (/brief) с постраничными подробностями, скрытый групповой /hero, личные тайны без утечки в чат, опциональные /tags, окна 2ч, 12ч и 24ч и /pause со сводкой.",
            ),
            (
                "2D-карты боя в PNG на Rust",
                "Крейт dnd-map считает дистанции 5e, линию видимости, укрытия и шаблоны AoE, а /map отправляет четкий PNG прямо в чат.",
            ),
            (
                "Память партии и импорт листов",
                "Сводки отделяют закрепленные улики, факты и гипотезы, рядом со шкалами сцен, отношениями с фракциями и импортом Foundry и D&D Beyond.",
            ),
        ],
        "turn_h2": "Как проходит один асинхронный ход",
        "turn_intro": (
            "Режим Group Privacy в Telegram остается включенным. Вы спокойно обсуждаете план в чате, "
            "а действие фиксируете прямым реплаем на сообщение мастера."
        ),
        "chat_steps": [
            (
                "Ironscribe · Открытие сцены",
                "Сцена: Таверна «Сломанное весло», вход. Ливень накрывает портовый квартал, у камина шепчутся о пропавших учениках гильдии. Что делаете?",
            ),
            (
                "Реплай игрока -> Карточка ставок (обновляется на месте при правке)",
                "Проверка: Ловкость (Воровские инструменты), формула 1d20+3, DC 14. Цена провала: отмычка ломается со скрежетом и привлекает стражу.",
            ),
            (
                "Ironscribe · Бросок в Rust и итог",
                "Бросок: 1d20 [15] + 3 = 18. Защелка тихо поддается, и вы замечаете слугу с татуировкой ворона о семи перьях. Сводка эпизода #1 сохранена (/summary).",
            ),
        ],
        "map_alt": "Стартовая тактическая карта таверны 12x10 в PNG от dnd-map со стенами, дверью, столами, водой и токенами героев и гоблинов",
        "map_caption": (
            "Реальный рендер из dnd-map (tiny-skia 0.12, PNG весом 3.8 КБ). "
            "Встроенный растровый шрифт 3x5 для координат A-L и 1-10 не требует внешних шрифтов."
        ),
        "compare_h2": "Что уже работает в v0.13 и что отложено",
        "compare_intro": (
            "Честные границы релиза полезнее общих обещаний. Ниже то, что проверено в CI и живом Telegram, и то, чего пока нет."
        ),
        "compare_rows": [
            ("Хранилище", "SQLite (два пула WAL + FTS5) и PostgreSQL 19 (JSONB + GIN)", "Атомарные коммиты и тесты в CI"),
            ("Бой, классы и форматы", "10 монстров SRD, двухфазные боссы, способности классов, ячейки заклинаний, /rest, режимы на 1-3 акта, 1-3 уровень", "Только CC-BY-4.0 SRD"),
            ("Telegram Bot API 10.5", "Компактные ходы (/brief) и кнопка подробностей, цветные и неактивные кнопки, скрытый /hero и тайны ЛС, /tags, Forum Topics, игра в ЛС и /cleanup", "Group Privacy включен; /tags требует права на теги"),
            ("LLM и мониторинг", "OpenAI-совместимые API (Google AI Studio (Gemini), OpenRouter, Ollama), OpenMetrics, Loki JSON и Tempo-трейсы", "Защищенный /admin/stats"),
            ("Безопасность и опции", "Защита от SSRF, /byok в ЛС (XChaCha20-Poly1305, выкл по умолчанию), Stars XTR (выкл по умолчанию), forbid(unsafe_code)", "Cargo Deny, Trivy, Hadolint"),
            ("Нет в v0.13", "Telegram Mini App, распознавание голоса, генерация картинок в чате", "Отложено на следующие этапы"),
        ],
        "install_h2": "Свой экземпляр за две минуты",
        "install_intro": (
            "Внешние рантаймы не нужны. Поднимите контейнер через Docker Compose с SQLite или PostgreSQL 19 либо соберите один бинарник на Rust."
        ),
        "tab_sqlite": "Docker (SQLite)",
        "tab_postgres": "Docker (Postgres 19)",
        "tab_source": "Из исходников",
        "copy_label": "Копировать",
        "copied_label": "Скопировано",
        "code_sqlite": (
            "git clone https://github.com/websanya/ironscribe.git\n"
            "cd ironscribe\n"
            "cp .env.example .env\n"
            "# Заполните TELEGRAM_BOT_TOKEN, LLM_BASE_URL, LLM_API_KEY, LLM_MODEL_DM\n"
            "docker compose --profile sqlite up -d"
        ),
        "code_postgres": (
            "git clone https://github.com/websanya/ironscribe.git\n"
            "cd ironscribe\n"
            "cp .env.example .env\n"
            "# Заполните POSTGRES_PASSWORD, TELEGRAM_BOT_TOKEN и LLM_*\n"
            "docker compose --profile postgres up -d"
        ),
        "code_source": (
            "cargo build --release --locked -p dnd-app\n"
            "set -a && source .env && set +a\n"
            "./target/release/ironscribe"
        ),
        "faq_h2": "Частые вопросы",
        "faqs": [
            (
                "Читает ли бот все сообщения в нашей группе Telegram?",
                "Нет. Оставьте Group Privacy включенным в BotFather. Бот получает только команды, нажатия кнопок и прямые реплаи на свои сообщения.",
            ),
            (
                "Может ли ИИ подкрутить кубы или сломать HP персонажа?",
                "Нет. Парсер и бросок кубов работают в Rust, а изменения HP и инвентаря проходят через валидируемые инструменты движка.",
            ),
            (
                "Какие LLM-провайдеры подходят?",
                "Любой OpenAI-совместимый Chat Completions API с поддержкой tool calling (OpenRouter, Google AI Studio, OpenAI, а также локальные Ollama и vLLM с флагом LLM_ALLOW_PRIVATE_URLS=true).",
            ),
            (
                "Что будет, если участник пропал на пару дней?",
                "Ход закроется по таймеру без штрафов и гибели персонажа. Когда участник вернется, команда /resume выдаст короткую догонялку.",
            ),
        ],
        "footer_note": f"Ironscribe v{VERSION}, автор Александр Гончаров (websanya). Двойная лицензия MIT / Apache-2.0.",
        "footer_links": [
            ("GitHub", REPO_URL),
            ("README (RU)", f"{REPO_URL}/blob/main/README.ru.md"),
            ("История версий", f"{REPO_URL}/blob/main/CHANGELOG.md"),
            ("llms.txt", f"{BASE_URL}/llms.txt"),
            ("Markdown-версия", f"{BASE_URL}/ru/index.md"),
            ("websanya.ru", "https://websanya.ru/"),
        ],
    },
}


def build_json_ld(lang: str) -> str:
    c = CONTENT[lang]
    is_ru = lang == "ru"
    person = {
        "@type": "Person",
        "@id": PERSON_ID,
        "url": "https://websanya.ru/",
        "name": "Александр Гончаров" if is_ru else "Alexander Goncharov",
        "alternateName": (
            ["websanya", "Alexander Goncharov", "Вебсаня"]
            if is_ru
            else ["websanya", "Александр Гончаров", "Вебсаня"]
        ),
        "sameAs": [
            "https://github.com/websanya",
            "https://t.me/websanya",
            "https://habr.com/ru/users/websanya/",
            "https://contacts.usetech.ru/websanya/",
        ],
    }
    software = {
        "@type": ["SoftwareApplication", "SoftwareSourceCode"],
        "@id": f"{c['canonical']}#software",
        "name": "Ironscribe",
        "description": c["description"],
        "url": c["canonical"],
        "codeRepository": REPO_URL,
        "programmingLanguage": "Rust",
        "applicationCategory": "GameApplication",
        "operatingSystem": "Linux, macOS, Docker",
        "softwareVersion": VERSION,
        "datePublished": RELEASE_DATE,
        "dateModified": RELEASE_DATE,
        "license": "https://opensource.org/license/mit",
        "downloadUrl": f"{REPO_URL}/releases",
        "installUrl": f"{c['canonical']}#install",
        "softwareRequirements": "Docker or Rust 1.94+, Telegram Bot API token, OpenAI-compatible LLM API key",
        "softwareHelp": f"{REPO_URL}/blob/main/{'README.ru.md' if is_ru else 'README.md'}",
        "screenshot": [f"{BASE_URL}/assets/hero.webp", f"{BASE_URL}/assets/tavern-map.png"],
        "featureList": [card[0] for card in c["cards"]],
        "author": {"@id": PERSON_ID},
        "offers": {"@type": "Offer", "price": "0", "priceCurrency": "USD"},
    }
    webpage = {
        "@type": "WebPage",
        "@id": f"{c['canonical']}#webpage",
        "url": c["canonical"],
        "name": c["title_clean"],
        "description": c["description"],
        "inLanguage": "ru-RU" if is_ru else "en-US",
        "isPartOf": {"@id": "https://websanya.github.io/#website"},
        "mainEntity": {"@id": f"{c['canonical']}#software"},
        "primaryImageOfPage": {"@type": "ImageObject", "url": c["og_image"]},
        "relatedLink": ["https://websanya.ru/", c["alt_url"]],
        "datePublished": RELEASE_DATE,
        "dateModified": RELEASE_DATE,
    }
    graph = {"@context": "https://schema.org", "@graph": [person, software, webpage]}
    return json.dumps(graph, ensure_ascii=False, indent=2).replace("</", "<\\/")


def render_page(lang: str) -> str:
    c = CONTENT[lang]
    ab = c["asset_base"]
    en_href = "./" if lang == "en" else "../"
    ru_href = "ru/" if lang == "en" else "./"
    en_current = ' aria-current="page"' if lang == "en" else ""
    ru_current = ' aria-current="page"' if lang == "ru" else ""

    pills_html = "\n".join(
        f'          <span class="meta-pill">{html.escape(p)}</span>' for p in c["pills"]
    )
    cards_html = "\n".join(
        f'        <article class="card">\n'
        f'          <h3>{html.escape(title)}</h3>\n'
        f'          <p>{html.escape(body)}</p>\n'
        f"        </article>"
        for title, body in c["cards"]
    )
    chat_html = "\n".join(
        f'        <div class="chat-bubble">\n'
        f'          <div class="chat-sender">{html.escape(sender)}</div>\n'
        f'          <div>{html.escape(body)}</div>\n'
        f"        </div>"
        for sender, body in c["chat_steps"]
    )
    rows_html = "\n".join(
        f"          <tr>\n"
        f'            <th scope="row">{html.escape(k)}</th>\n'
        f"            <td>{html.escape(v)}</td>\n"
        f"            <td>{html.escape(note)}</td>\n"
        f"          </tr>"
        for k, v, note in c["compare_rows"]
    )
    faq_html = "\n".join(
        f"        <details>\n"
        f"          <summary>{html.escape(q)}</summary>\n"
        f"          <p>{html.escape(a)}</p>\n"
        f"        </details>"
        for q, a in c["faqs"]
    )
    footer_links_html = "\n".join(
        f'        <a href="{html.escape(url)}">{html.escape(label)}</a>'
        for label, url in c["footer_links"]
    )

    th_area = "Область" if lang == "ru" else "Area"
    th_status = "Реализация" if lang == "ru" else "Implementation"
    th_notes = "Проверка и границы" if lang == "ru" else "Verification and scope"

    return f"""<!DOCTYPE html>
<html lang="{c['lang']}" data-asset-base="{ab}">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <meta http-equiv="Content-Security-Policy" content="{CSP}">
  <meta name="color-scheme" content="dark light">
  <meta id="meta-theme-color" name="theme-color" content="#12100e">
  <title>{html.escape(c['title_clean'])}</title>
  <meta name="description" content="{html.escape(c['description'])}">
  <link rel="canonical" href="{c['canonical']}">
  <link rel="alternate" hreflang="en" href="{BASE_URL}/">
  <link rel="alternate" hreflang="ru" href="{BASE_URL}/ru/">
  <link rel="alternate" hreflang="x-default" href="{BASE_URL}/">
  <link rel="alternate" type="text/markdown" href="{c['md_url']}">
  <link rel="me" href="https://websanya.ru/">
  <link rel="me" href="https://github.com/websanya">
  <link rel="icon" href="{ab}favicon.ico" sizes="32x32">
  <link rel="icon" type="image/png" sizes="48x48" href="{ab}favicon-48x48.png">
  <link rel="icon" type="image/svg+xml" href="{ab}favicon.svg" sizes="any">
  <link rel="apple-touch-icon" sizes="180x180" href="{ab}apple-touch-icon.png">
  <link rel="manifest" href="{ab}site.webmanifest">
  <link rel="preload" as="image" href="{ab}assets/hero.webp" fetchpriority="high">
  <meta property="og:type" content="website">
  <meta property="og:site_name" content="Ironscribe">
  <meta property="og:title" content="{html.escape(c['title_clean'])}">
  <meta property="og:description" content="{html.escape(c['description'])}">
  <meta property="og:url" content="{c['canonical']}">
  <meta property="og:locale" content="{c['locale']}">
  <meta property="og:locale:alternate" content="{c['locale_alt']}">
  <meta property="og:image" content="{c['og_image']}">
  <meta property="og:image:type" content="image/png">
  <meta property="og:image:width" content="1200">
  <meta property="og:image:height" content="630">
  <meta property="og:image:alt" content="{html.escape(c['og_alt'])}">
  <meta name="twitter:card" content="summary_large_image">
  <meta name="twitter:title" content="{html.escape(c['title_clean'])}">
  <meta name="twitter:description" content="{html.escape(c['description'])}">
  <meta name="twitter:image" content="{c['og_image']}">
  <meta name="twitter:image:alt" content="{html.escape(c['og_alt'])}">
  <script src="{ab}theme-init.js"></script>
  <link rel="stylesheet" href="{ab}styles.css">
  <script type="application/ld+json">
{build_json_ld(lang)}
  </script>
</head>
<body>
  <a class="skip-link" href="#main">{html.escape(c['skip'])}</a>
  <header class="site-header">
    <div class="container header-inner">
      <a class="brand" href="{c['canonical']}">
        <img src="{ab}favicon.svg" alt="" width="28" height="28">
        <span>Ironscribe</span>
      </a>
      <nav class="nav-links" aria-label="Primary">
        <a href="#features">{html.escape(c['nav_features'])}</a>
        <a href="#turn-loop">{html.escape(c['nav_turn'])}</a>
        <a href="#install">{html.escape(c['nav_install'])}</a>
        <a href="#faq">{html.escape(c['nav_faq'])}</a>
        <a href="{REPO_URL}">{html.escape(c['nav_github'])}</a>
      </nav>
      <div class="header-controls">
        <nav class="lang-switch" aria-label="Language">
          <a href="{en_href}" hreflang="en" lang="en"{en_current}>EN</a>
          <a href="{ru_href}" hreflang="ru" lang="ru"{ru_current}>RU</a>
        </nav>
        <button id="theme-toggle" class="theme-btn" type="button" aria-pressed="false">{html.escape(c['theme_label'])}</button>
      </div>
    </div>
  </header>

  <main id="main">
    <section class="hero">
      <div class="container hero-grid">
        <div>
          <span class="eyebrow">{html.escape(c['eyebrow'])}</span>
          <h1>{html.escape(c['h1'])}</h1>
          <p class="lead">{html.escape(c['lead'])}</p>
          <div class="cta-row">
            <a class="btn btn-primary" href="#install">{html.escape(c['cta_primary'])}</a>
            <a class="btn btn-secondary" href="{REPO_URL}">{html.escape(c['cta_secondary'])}</a>
          </div>
          <div class="meta-strip">
{pills_html}
          </div>
        </div>
        <figure class="hero-media">
          <img src="{ab}assets/hero.webp" alt="{html.escape(c['hero_alt'])}" width="1280" height="720" fetchpriority="high">
        </figure>
      </div>
    </section>

    <section id="features" class="band">
      <div class="container">
        <h2>{html.escape(c['features_h2'])}</h2>
        <p class="section-intro">{html.escape(c['features_intro'])}</p>
        <div class="cards-grid">
{cards_html}
        </div>
      </div>
    </section>

    <section id="turn-loop" class="band">
      <div class="container">
        <h2>{html.escape(c['turn_h2'])}</h2>
        <p class="section-intro">{html.escape(c['turn_intro'])}</p>
        <div class="split-showcase">
          <div class="chat-mock">
{chat_html}
          </div>
          <figure class="map-frame">
            <img src="{ab}assets/tavern-map.png" alt="{html.escape(c['map_alt'])}" width="508" height="428" loading="lazy">
            <figcaption>{html.escape(c['map_caption'])}</figcaption>
          </figure>
        </div>
      </div>
    </section>

    <section id="scope" class="band">
      <div class="container">
        <h2>{html.escape(c['compare_h2'])}</h2>
        <p class="section-intro">{html.escape(c['compare_intro'])}</p>
        <div class="table-wrap">
          <table>
            <thead>
              <tr>
                <th scope="col">{th_area}</th>
                <th scope="col">{th_status}</th>
                <th scope="col">{th_notes}</th>
              </tr>
            </thead>
            <tbody>
{rows_html}
            </tbody>
          </table>
        </div>
      </div>
    </section>

    <section id="install" class="band">
      <div class="container">
        <h2>{html.escape(c['install_h2'])}</h2>
        <p class="section-intro">{html.escape(c['install_intro'])}</p>
        <div class="tablist" role="tablist" aria-label="Install methods">
          <button id="tab-sqlite" role="tab" type="button" aria-selected="true" aria-controls="panel-sqlite" tabindex="0">{html.escape(c['tab_sqlite'])}</button>
          <button id="tab-postgres" role="tab" type="button" aria-selected="false" aria-controls="panel-postgres" tabindex="-1">{html.escape(c['tab_postgres'])}</button>
          <button id="tab-source" role="tab" type="button" aria-selected="false" aria-controls="panel-source" tabindex="-1">{html.escape(c['tab_source'])}</button>
        </div>
        <div id="panel-sqlite" role="tabpanel" aria-labelledby="tab-sqlite" class="code-card">
          <button class="copy-btn" type="button" data-copy-target="code-sqlite" data-copied-label="{html.escape(c['copied_label'])}">{html.escape(c['copy_label'])}</button>
          <pre><code id="code-sqlite">{html.escape(c['code_sqlite'])}</code></pre>
        </div>
        <div id="panel-postgres" role="tabpanel" aria-labelledby="tab-postgres" class="code-card" hidden>
          <button class="copy-btn" type="button" data-copy-target="code-postgres" data-copied-label="{html.escape(c['copied_label'])}">{html.escape(c['copy_label'])}</button>
          <pre><code id="code-postgres">{html.escape(c['code_postgres'])}</code></pre>
        </div>
        <div id="panel-source" role="tabpanel" aria-labelledby="tab-source" class="code-card" hidden>
          <button class="copy-btn" type="button" data-copy-target="code-source" data-copied-label="{html.escape(c['copied_label'])}">{html.escape(c['copy_label'])}</button>
          <pre><code id="code-source">{html.escape(c['code_source'])}</code></pre>
        </div>
      </div>
    </section>

    <section id="faq" class="band">
      <div class="container">
        <h2>{html.escape(c['faq_h2'])}</h2>
        <div class="faq-list">
{faq_html}
        </div>
      </div>
    </section>
  </main>

  <footer class="site-footer">
    <div class="container footer-inner">
      <div>{html.escape(c['footer_note'])}</div>
      <div class="footer-links">
{footer_links_html}
      </div>
    </div>
  </footer>
  <script src="{ab}app.js" defer></script>
</body>
</html>
"""


def render_404() -> str:
    return f"""<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <meta name="robots" content="noindex">
  <meta http-equiv="Content-Security-Policy" content="{CSP}">
  <meta name="color-scheme" content="dark light">
  <meta id="meta-theme-color" name="theme-color" content="#12100e">
  <title>Page not found, Ironscribe</title>
  <link rel="icon" href="/ironscribe/favicon.ico" sizes="32x32">
  <link rel="icon" type="image/svg+xml" href="/ironscribe/favicon.svg" sizes="any">
  <script src="/ironscribe/theme-init.js"></script>
  <link rel="stylesheet" href="/ironscribe/styles.css">
</head>
<body>
  <main class="container hero">
    <span class="eyebrow">404</span>
    <h1>Page not found</h1>
    <p class="lead">The requested page does not exist under /ironscribe/.</p>
    <div class="cta-row">
      <a class="btn btn-primary" href="/ironscribe/">Open Ironscribe (EN)</a>
      <a class="btn btn-secondary" href="/ironscribe/ru/">Открыть Ironscribe (RU)</a>
    </div>
  </main>
</body>
</html>
"""


def render_sitemap() -> str:
    return f"""<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9"
        xmlns:xhtml="http://www.w3.org/1999/xhtml">
  <url>
    <loc>{BASE_URL}/</loc>
    <lastmod>{RELEASE_DATE}</lastmod>
    <xhtml:link rel="alternate" hreflang="en" href="{BASE_URL}/"/>
    <xhtml:link rel="alternate" hreflang="ru" href="{BASE_URL}/ru/"/>
    <xhtml:link rel="alternate" hreflang="x-default" href="{BASE_URL}/"/>
  </url>
  <url>
    <loc>{BASE_URL}/ru/</loc>
    <lastmod>{RELEASE_DATE}</lastmod>
    <xhtml:link rel="alternate" hreflang="en" href="{BASE_URL}/"/>
    <xhtml:link rel="alternate" hreflang="ru" href="{BASE_URL}/ru/"/>
    <xhtml:link rel="alternate" hreflang="x-default" href="{BASE_URL}/"/>
  </url>
</urlset>
"""


def render_llms_txt() -> str:
    return f"""# Ironscribe

> Open-source self-hosted AI Dungeon Master Telegram bot for async D&D 5e groups, written in Rust (edition 2024) by Alexander Goncharov (websanya). Combines an OpenAI-compatible LLM narrator with a deterministic Rust dice, rules, turn-window, and 2D PNG battlemap engine.

### Disambiguation

Ironscribe is an open-source Rust Telegram bot for tabletop D&D 5e play (`github.com/websanya/ironscribe`), unrelated to commercial transcription services or similarly named fantasy novels.

### Verified facts (v{VERSION}, {RELEASE_DATE})

- Workspace written in Rust with `#![forbid(unsafe_code)]`, dual-licensed MIT or Apache-2.0.
- Storage supports SQLite (WAL + FTS5) and PostgreSQL 19 (JSONB + GIN full-text search).
- Rules engine covers CC-BY-4.0 SRD 5.1 (2014), SRD 5.2 (2024), and Rules-Lite, with a 10-monster SRD bestiary (goblin, skeleton, wolf, bandit, orc, cultist, bugbear, ogre, cult_fanatic, wight), deterministic enemy attacks against hero AC, two-phase bosses with telegraphed save attacks, and JSON character import from Foundry VTT and D&D Beyond.
- Hero sheets (`/hero`) include Fighter, Rogue, Cleric, and Wizard signature abilities, spell slots (`●●○`), party Aid and Revive for `0 HP` allies, Inspiration on natural 20 (`2d20kh1`), complications on natural 1, and level 1-3 perks.
- `/new_oneshot` offers three adventure lengths (Oneshot 1 act, Evening 2 acts, Saga 3 acts) with scene tracks (negotiation, chase, heist flashbacks, investigation), faction standing (`-3..+3`), and `/rest` (short vs long rest advancing the threat clock, blocked in combat).
- Tactical maps (`dnd-map`) render pure-Rust PNG grids via `tiny-skia 0.12` with 5e Chebyshev distance, line of sight, cover, and AoE templates.
- Bot API 10.5 powers styled/disabled buttons, ephemeral group `/hero` cards with a share button, non-leaking personal DM secrets with a private DM deep-link fallback, and opt-in `/tags on|off` restoring prior tags after the finale (requires the tag-management permission for the bot).
- Compact single-card turn delivery (`/brief [on|off]`, `SHORT_DELIVERY_ENABLED=true` by default) caps prose length and visible character count, moves oversized roll math into one overflow reply, and stores public turn records in `turn_records` for paginated ephemeral or DM viewing with zero extra LLM calls.
- Optional Telegram Stars (`XTR` via `/donate`, `/paysupport`, `/terms`, admin `/refund`) and private-DM `/byok` (`XChaCha20-Poly1305` encryption, SSRF guard) ship disabled by default.
- Telegram Group Privacy stays enabled; players declare actions via direct reply to scenes in groups (or directly in DMs), receive stakes before rolling, and never stall waiting on paused members.

### Non-goals in v{VERSION}

- No Telegram Mini App UI yet.
- No voice-to-text transcription or live chat image generation.
- No hidden GM dice rolls behind a screen (every roll is shown with its breakdown in the chat where the action is declared).
- No non-SRD proprietary D&D content (bundled mechanics follow CC-BY-4.0 SRD 5.1 and 5.2).

## Documentation

- [Project page (English)]({BASE_URL}/): Overview, turn loop, battlemap preview, and Docker setup.
- [Project page (Russian)]({BASE_URL}/ru/): Russian overview, commands, and Docker setup.
- [English Markdown mirror]({BASE_URL}/index.md): Plain Markdown mirror of the English landing page.
- [Russian Markdown mirror]({BASE_URL}/ru/index.md): Plain Markdown mirror of the Russian landing page.

## Source and releases

- [GitHub repository]({REPO_URL}): Rust workspace source code, Dockerfile, and Docker Compose profiles.
- [README (English)]({REPO_URL}/blob/main/README.md): Architecture, commands, and quick start in English.
- [README (Russian)]({REPO_URL}/blob/main/README.ru.md): Architecture, commands, and quick start in Russian.
- [Changelog]({REPO_URL}/blob/main/CHANGELOG.md): Release history and version dates.
- [Security policy]({REPO_URL}/blob/main/SECURITY.md): Responsible disclosure and hardening notes.
- [SRD attribution]({REPO_URL}/blob/main/ATTRIBUTION.md): CC-BY-4.0 licensing for SRD 5.1 and 5.2.
"""


def render_md_mirror(lang: str) -> str:
    c = CONTENT[lang]
    version_line = (
        f"Версия {VERSION} от {RELEASE_DATE}. Исходный код в {REPO_URL}."
        if lang == "ru"
        else f"Version {VERSION}, released {RELEASE_DATE}. Source repository at {REPO_URL}."
    )
    lines = [
        f"# {c['title_clean']}",
        "",
        c["lead"],
        "",
        version_line,
        "",
        f"## {c['features_h2']}",
        "",
        c["features_intro"],
        "",
    ]
    for title, body in c["cards"]:
        lines.append(f"### {title}")
        lines.append("")
        lines.append(body)
        lines.append("")
    lines.extend([f"## {c['compare_h2']}", "", c["compare_intro"], ""])
    for k, v, note in c["compare_rows"]:
        lines.append(f"- {k} ({note}). {v}.")
    lines.extend(
        [
            "",
            f"## {c['install_h2']}",
            "",
            "```bash",
            c["code_sqlite"],
            "```",
            "",
            f"## {c['faq_h2']}",
            "",
        ]
    )
    for q, a in c["faqs"]:
        lines.append(f"### {q}")
        lines.append("")
        lines.append(a)
        lines.append("")
    return "\n".join(lines).rstrip() + "\n"


def check_changelog_sync() -> None:
    changelog = (ROOT / "CHANGELOG.md").read_text(encoding="utf-8")
    m = re.search(r"^## \[([^\]]+)\] - (\d{4}-\d{2}-\d{2})", changelog, re.M)
    if not m:
        raise SystemExit("CHANGELOG.md missing top '## [version] - YYYY-MM-DD' heading")
    cl_ver, cl_date = m.group(1), m.group(2)
    if cl_ver != VERSION or cl_date != RELEASE_DATE:
        raise SystemExit(
            f"Version/date mismatch: build-site.py has ({VERSION}, {RELEASE_DATE}), "
            f"CHANGELOG.md has ({cl_ver}, {cl_date})"
        )


def expected_files() -> dict[pathlib.Path, str]:
    return {
        SITE / "index.html": render_page("en"),
        SITE / "ru" / "index.html": render_page("ru"),
        SITE / "404.html": render_404(),
        SITE / "sitemap.xml": render_sitemap(),
        SITE / "llms.txt": render_llms_txt(),
        SITE / "index.md": render_md_mirror("en"),
        SITE / "ru" / "index.md": render_md_mirror("ru"),
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true", help="Verify generated files without writing")
    args = parser.parse_args()

    check_changelog_sync()
    targets = expected_files()

    if args.check:
        mismatches = []
        for path, content in targets.items():
            if not path.exists() or path.read_text(encoding="utf-8") != content:
                mismatches.append(str(path.relative_to(ROOT)))
        if mismatches:
            print("Out-of-date generated site files:", ", ".join(mismatches), file=sys.stderr)
            return 1
        print("Site check OK: all generated files and CHANGELOG.md are in sync.")
        return 0

    for path, content in targets.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
    print(f"Generated {len(targets)} site files for v{VERSION} ({RELEASE_DATE}).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
