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

VERSION = "0.15.0"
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
        "title": "Ironscribe, a Telegram bot for D&D 5e with an AI Dungeon Master",
        "title_clean": "Ironscribe, a Telegram bot for D&D 5e with an AI Dungeon Master",
        "description": (
            "Play D&D 5e in a Telegram group on your own schedule. Ironscribe narrates scenes with AI "
            "and uses Rust to roll dice, apply the rules and track turns."
        ),
        "skip": "Skip to content",
        "nav_story": "How it plays",
        "nav_install": "Install",
        "nav_faq": "Questions",
        "nav_github": "GitHub",
        "theme_label": "Switch between night and dawn",
        "h1": "Play D&D\u00a05e in your Telegram group",
        "lead": (
            "An AI Dungeon Master tells the story. Code rolls the dice. "
            "Nobody has to be online at the same time."
        ),
        "cta_primary": "Run your own bot",
        "hero_hint": "Scroll to follow a party through one adventure",
        "chat_label": "Group chat replay",
        "chat_title": "Ashen Dawn",
        "chat_members": "4 players and Ironscribe",
        "stops": [
            (
                "tavern",
                "Talk all you like. The bot waits.",
                "Plan, argue, send memes. Ironscribe only hears commands, button taps and replies to its own messages. "
                "When your hero is ready to act, reply to the scene.",
            ),
            (
                "stakes",
                "Know the risk before you roll",
                "First you see the check, the difficulty and the price of failure. Then code rolls the die and shows "
                "the math. The AI never touches the result.",
            ),
            (
                "fork",
                "At a fork, the party votes",
                "Whoever is around decides, so a quiet friend can't block the road. This party is split. "
                "Break the tie in the chat.",
            ),
            (
                "road",
                "Busy friends don't stop the story",
                "A turn stays open for 12 hours by default and closes early once everyone has acted. Miss one and your "
                "hero is not punished. Send /resume for a short recap.",
            ),
            (
                "attic",
                "Fights happen on a grid",
                "Distance, cover and line of sight follow the 5e rules. Send /map and the bot draws the battlefield "
                "in the chat.",
            ),
            (
                "ending",
                "Not every ending is kind",
                "Choose a tone at the start: Classic, Grim or Brutal. The darker it is, the more often the story hides "
                "an ugly truth.",
            ),
        ],
        "chat": [
            {"at": 1.02, "who": "bot", "title": "The Broken Oar tavern", "text": "It is pouring outside. By the fire, people argue about the guild's missing apprentices.", "ask": "What do you do?"},
            {"at": 1.16, "who": "torin", "text": "that servant keeps hiding his wrist, no?"},
            {"at": 1.30, "who": "elara", "text": "wait, this is my stop"},
            {"at": 1.46, "who": "lyra", "reply": "The Broken Oar tavern", "text": "I buy the servant a drink and get a look at his wrist"},
            {
                "at": 2.0,
                "who": "bot",
                "title": "Stakes · Lyra",
                "text": "Understood: distract the servant with a drink and see what he is hiding.",
                "facts": [("Check", "Sleight of Hand"), ("Formula", "1d20+5"), ("Target", "DC 13"), ("If it fails", "he slips out the back door")],
                "keys": [("🎲 Risk it", True), ("🛡 Play it safe", False)],
            },
            {"at": 2.42, "who": "bot", "roll": "Lyra · 1d20+5 [14] = 19 against 13 · success", "text": "A raven with seven feathers. He sees you looking and goes pale."},
            {"at": 3.0, "who": "bot", "title": "The west arch", "text": "The road forks under the arch. A dark passage on the left, a bridge on the right.", "vote": [("passage", "Take the dark passage"), ("bridge", "Go to the lookout on the bridge")]},
            {"at": 3.14, "who": "torin", "text": "passage, obviously"},
            {"at": 3.26, "who": "bran", "text": "bridge. passages are where we die"},
            {"at": 3.3, "who": "bot", "when": "voted-passage", "text": "The party has decided: the dark passage."},
            {"at": 3.3, "who": "bot", "when": "voted-bridge", "text": "The party has decided: the bridge."},
            {"at": 3.66, "who": "bot", "when": "tie", "text": "Time is up and the vote is tied. The captain's choice decides: the bridge."},
            {"at": 4.02, "who": "bot", "when": "bridge", "title": "Talks at the bridge", "text": "The lookout turns to you. He knows a guide who can take you to the attic, in exchange for a favour."},
            {"at": 4.02, "who": "bot", "when": "passage", "title": "Ambush in the niche", "text": "The passage narrows. Bandits with ropes and hooks step out of the dark."},
            {"at": 4.18, "who": "bran", "when": "bridge", "text": "I ask what the favour is"},
            {"at": 4.18, "who": "lyra", "when": "passage", "text": "I throw sand in the leader's eyes"},
            {"at": 4.32, "who": "bot", "text": "Acted: Lyra, Bran, Elara · Waiting for: Torin"},
            {"at": 4.5, "who": "bot", "text": "The deadline has passed. The story moves on, and Torin stays unharmed."},
            {"at": 4.64, "who": "torin", "text": "`/resume` sorry, double shift"},
            {"at": 5.02, "who": "bot", "title": "Finale: the attic of the Crooked Key", "text": "An altar of the Ashen Dawn. The missing apprentices are locked inside a chalk circle."},
            {"at": 5.18, "who": "torin", "text": "`/map`"},
            {"at": 5.28, "who": "bot", "map": "Battle map: the party in the attic, the altar guardian and two apprentices in a chalk circle"},
            {"at": 5.44, "who": "bran", "text": "I drag the apprentices out of the circle"},
            {"at": 5.58, "who": "bot", "roll": "Bran · 1d20+2 [12] = 14 against 15 · success with a cost", "text": "They are out. The guardian's staff finds you first."},
            {"at": 6.02, "who": "bot", "title": "Pyrrhic victory", "text": "The apprentices are alive. Outside, the dawn is grey with ash."},
            {"at": 6.2, "who": "elara", "text": "same time next week?"},
            {"at": 6.34, "who": "torin", "text": "there is no time. that's the point"},
        ],
        "heroes": {"torin": "Torin", "lyra": "Lyra", "bran": "Bran", "elara": "Elara"},
        "features": [
            "Dice rolls and 5e rules in Rust",
            "Stakes shown before every roll",
            "Turns with deadlines, pause and recap",
            "Party votes",
            "Battle maps in the chat",
            "Classic, Grim and Brutal campaign tones",
            "Character import from Foundry VTT and D&D Beyond",
        ],
        "install_h2": "Set up your table",
        "install_steps": [
            "Create a bot with @BotFather. Leave Group Privacy on.",
            "Get an API key for a model with tool calling: OpenRouter, Google AI Studio, OpenAI, or your own Ollama.",
            "Start the server and fill in `.env` with the token and the key.",
            "Add the bot to your group and send `/new_oneshot`.",
        ],
        "tab_sqlite": "SQLite",
        "tab_postgres": "Postgres 19",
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
        "faq_h2": "Before the first roll",
        "faqs": [
            (
                "Which language does it play in?",
                "Russian. The Dungeon Master and the menus speak Russian for now, so the chat on this page is a translation.",
            ),
            (
                "Does it read every message in our group?",
                "No. With Group Privacy on, Telegram only sends the bot commands, button taps and replies to its own messages.",
            ),
            (
                "Can the AI fudge a roll or a hero's health?",
                "No. Dice are rolled in Rust, and changes to health and items are checked by the engine.",
            ),
            (
                "Can I bring my own character?",
                "Yes, as JSON from Foundry VTT or D&D Beyond. Or send /join and pick a ready fighter, rogue, cleric or wizard.",
            ),
            (
                "What does it cost?",
                "The bot is free and open source. You pay your model provider for the tokens, or nothing if you run a local model.",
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
        "title": "Ironscribe, Telegram-бот для партий в D&D 5e с ИИ-мастером",
        "title_clean": "Ironscribe, Telegram-бот для партий в D&D 5e с ИИ-мастером",
        "description": (
            "Играйте в D&D 5e в группе Telegram, когда есть время. ИИ-мастер описывает сцены, "
            "а движок на Rust бросает кубики, применяет правила и следит за ходами."
        ),
        "skip": "Перейти к содержимому",
        "nav_story": "Как играть",
        "nav_install": "Запуск",
        "nav_faq": "Вопросы",
        "nav_github": "GitHub",
        "theme_label": "Переключить ночь и рассвет",
        "h1": "D&D\u00a05e прямо в\u00a0группе Telegram",
        "lead": (
            "ИИ-мастер ведет историю. Кубики бросает код. "
            "Собираться в чате одновременно не нужно."
        ),
        "cta_primary": "Запустить своего бота",
        "hero_hint": "Листайте, чтобы пройти с отрядом одно приключение",
        "chat_label": "Запись группового чата",
        "chat_title": "Пепельный рассвет",
        "chat_members": "4 игрока и Ironscribe",
        "stops": [
            (
                "tavern",
                "Болтайте сколько угодно. Бот подождет.",
                "Спорьте, стройте планы, шлите мемы. Ironscribe видит только команды, кнопки и ответы на свои сообщения. "
                "Когда герой готов действовать, ответьте на сцену.",
            ),
            (
                "stakes",
                "Риск виден до броска",
                "Сначала вы видите проверку, сложность и цену провала. Потом код бросает кубик и показывает расчет. "
                "ИИ на результат не влияет.",
            ),
            (
                "fork",
                "На развилке отряд голосует",
                "Решают те, кто на связи, поэтому молчун никого не задержит. Сейчас голоса разделились. "
                "Ваш голос в чате решит спор.",
            ),
            (
                "road",
                "Занятой друг не остановит игру",
                "Ход открыт 12 часов и закрывается раньше, если все уже сходили. Пропустили? Героя за это не накажут. "
                "Команда /resume коротко расскажет, что было.",
            ),
            (
                "attic",
                "Бой идет по клеткам",
                "Дистанция, укрытия и линия видимости считаются по правилам 5e. Отправьте /map, и бот нарисует поле боя "
                "прямо в чате.",
            ),
            (
                "ending",
                "Не каждый финал добрый",
                "Тон выбирают на старте: «Классика», «Мрачный» или «Без пощады». Чем он темнее, тем чаще в истории "
                "спрятана неприятная правда.",
            ),
        ],
        "chat": [
            {"at": 1.02, "who": "bot", "title": "Таверна «Сломанное весло»", "text": "За окном ливень. У камина спорят о пропавших учениках гильдии.", "ask": "Что делаете?"},
            {"at": 1.16, "who": "torin", "text": "слуга все время прячет запястье, видели?"},
            {"at": 1.30, "who": "elara", "text": "минуту, моя остановка"},
            {"at": 1.46, "who": "lyra", "reply": "Таверна «Сломанное весло»", "text": "Угощаю слугу и пытаюсь разглядеть запястье"},
            {
                "at": 2.0,
                "who": "bot",
                "title": "Ставки · Лира",
                "text": "Понял так: отвлечь слугу выпивкой и увидеть, что он прячет.",
                "facts": [("Проверка", "Ловкость рук"), ("Формула", "1d20+5"), ("Цель", "DC 13"), ("Цена провала", "слуга уйдет через черный ход")],
                "keys": [("🎲 Рискнуть", True), ("🛡 Безопасно", False)],
            },
            {"at": 2.42, "who": "bot", "roll": "Лира · 1d20+5 [14] = 19 против 13 · успех", "text": "Ворон с семью перьями. Слуга замечает ваш взгляд и бледнеет."},
            {"at": 3.0, "who": "bot", "title": "Западная арка", "text": "Под аркой развилка. Слева темный ход, справа мост.", "vote": [("passage", "Свернуть в темный ход"), ("bridge", "Выйти к дозорному у моста")]},
            {"at": 3.14, "who": "torin", "text": "в ход, конечно"},
            {"at": 3.26, "who": "bran", "text": "мост. в ходах мы обычно умираем"},
            {"at": 3.3, "who": "bot", "when": "voted-passage", "text": "Отряд решил: темный ход."},
            {"at": 3.3, "who": "bot", "when": "voted-bridge", "text": "Отряд решил: мост."},
            {"at": 3.66, "who": "bot", "when": "tie", "text": "Время вышло, голоса поровну. Решает выбор капитана: мост."},
            {"at": 4.02, "who": "bot", "when": "bridge", "title": "Переговоры у моста", "text": "Дозорный поворачивается к вам. Он даст проводника к чердаку в обмен на услугу."},
            {"at": 4.02, "who": "bot", "when": "passage", "title": "Засада в нише", "text": "Ход сужается. Из темноты выходят бандиты с веревками и крючьями."},
            {"at": 4.18, "who": "bran", "when": "bridge", "text": "Спрашиваю, что за услуга"},
            {"at": 4.18, "who": "lyra", "when": "passage", "text": "Бросаю песок в глаза главарю"},
            {"at": 4.32, "who": "bot", "text": "Сходили: Лира, Бран, Элара · Ждем: Торин"},
            {"at": 4.5, "who": "bot", "text": "Срок вышел. История идет дальше, Торин цел."},
            {"at": 4.64, "who": "torin", "text": "`/resume` простите, двойная смена"},
            {"at": 5.02, "who": "bot", "title": "Финал: чердак «Кривого ключа»", "text": "Алтарь «Пепельного рассвета». Пропавшие ученики заперты в меловом круге."},
            {"at": 5.18, "who": "torin", "text": "`/map`"},
            {"at": 5.28, "who": "bot", "map": "Карта боя: отряд на чердаке, хранитель алтаря и двое учеников в меловом круге"},
            {"at": 5.44, "who": "bran", "text": "Вытаскиваю учеников из круга"},
            {"at": 5.58, "who": "bot", "roll": "Бран · 1d20+2 [12] = 14 против 15 · успех с ценой", "text": "Ученики на свободе. Но посох хранителя находит вас первым."},
            {"at": 6.02, "who": "bot", "title": "Пиррова победа", "text": "Ученики живы. Рассвет за окном серый от пепла."},
            {"at": 6.2, "who": "elara", "text": "через неделю в то же время?"},
            {"at": 6.34, "who": "torin", "text": "нет никакого времени, в этом и смысл"},
        ],
        "heroes": {"torin": "Торин", "lyra": "Лира", "bran": "Бран", "elara": "Элара"},
        "features": [
            "Броски кубиков и правила 5e на Rust",
            "Ставки до каждого броска",
            "Ходы со сроком, паузой и пересказом",
            "Голосования отряда",
            "Карты боя в чате",
            "Тоны кампании: «Классика», «Мрачный», «Без пощады»",
            "Импорт персонажей из Foundry VTT и D&D Beyond",
        ],
        "install_h2": "Соберите свой стол",
        "install_steps": [
            "Создайте бота в @BotFather. Group Privacy оставьте включенным.",
            "Получите ключ API для модели с tool calling: OpenRouter, Google AI Studio, OpenAI или своя Ollama.",
            "Запустите сервер, вписав токен и ключ в `.env`.",
            "Добавьте бота в группу и отправьте `/new_oneshot`.",
        ],
        "tab_sqlite": "SQLite",
        "tab_postgres": "Postgres 19",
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
        "faq_h2": "Перед первым броском",
        "faqs": [
            (
                "Бот читает всю нашу переписку?",
                "Нет. При включенном Group Privacy Telegram передает боту только команды, нажатия кнопок и ответы на его сообщения.",
            ),
            (
                "Может ли ИИ подкрутить бросок или здоровье героя?",
                "Нет. Кубики бросает код на Rust, а изменения здоровья и предметов проверяет движок.",
            ),
            (
                "Можно играть своим персонажем?",
                "Да, загрузите JSON из Foundry VTT или D&D Beyond. Или отправьте /join и выберите готового воина, плута, жреца или мага.",
            ),
            (
                "Сколько это стоит?",
                "Бот бесплатный, код открыт. Платите только провайдеру модели за токены, а с локальной моделью ничего.",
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
        "screenshot": [f"{BASE_URL}/assets/world-night.webp", f"{BASE_URL}/assets/tavern-map.png"],
        "featureList": c["features"],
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


def rich(text: str) -> str:
    """Escape text and turn `code` spans into <code>."""
    return re.sub(r"`([^`]+)`", r"<code>\1</code>", html.escape(text))


# The attic from the starter adventure on a 7x7 grid: (column, row, class).
MAP_TOKENS = [
    (1, 5, "torin"), (3, 5, "lyra"), (5, 4, "bran"), (1, 3, "elara"),
    (3, 2, "foe"), (1, 2, "foe"), (5, 2, "ally"), (5, 3, "ally"),
]


def render_map(label: str) -> str:
    lines = "".join(f"M{i * 20} 0V140M0 {i * 20}H140" for i in range(8))
    tokens = "".join(
        f'<circle class="{kind}" cx="{x * 20 + 10}" cy="{y * 20 + 10}" r="7"/>' for x, y, kind in MAP_TOKENS
    )
    return (
        f'<svg class="battle-map" viewBox="-2 -2 144 144" role="img" aria-label="{html.escape(label)}">'
        f'<path class="grid" d="{lines}"/><rect class="altar" x="50" y="4" width="40" height="13"/>'
        f'<circle class="chalk" cx="110" cy="60" r="21"/>{tokens}</svg>'
    )


def render_message(c: dict, m: dict) -> str:
    who = m["who"]
    name = "Ironscribe" if who == "bot" else c["heroes"][who]
    when = f' data-when="{m["when"]}"' if "when" in m else ""
    parts = [f'<p class="who">{html.escape(name)}</p>']
    if "reply" in m:
        parts.append(f'<p class="quote">{html.escape(m["reply"])}</p>')
    if "title" in m:
        parts.append(f'<p class="scene">{html.escape(m["title"])}</p>')
    if "roll" in m:
        parts.append(f'<p class="roll">{html.escape(m["roll"])}</p>')
    if "text" in m:
        parts.append(f'<p>{rich(m["text"])}</p>')
    if "ask" in m:
        parts.append(f'<p class="ask">{html.escape(m["ask"])}</p>')
    if "map" in m:
        parts.append(render_map(m["map"]))
    if "facts" in m:
        rows = "".join(f"<div><dt>{html.escape(k)}</dt><dd>{html.escape(v)}</dd></div>" for k, v in m["facts"])
        parts.append(f"<dl>{rows}</dl>")
    if "keys" in m:
        keys = "".join(
            f'<span class="key{" is-pressed" if pressed else ""}">{html.escape(k)}</span>' for k, pressed in m["keys"]
        )
        parts.append(f'<div class="keys" aria-hidden="true">{keys}</div>')
    if "vote" in m:
        keys = "".join(
            f'<button class="key" type="button" data-vote="{k}" aria-pressed="false">{html.escape(v)}</button>'
            for k, v in m["vote"]
        )
        parts.append(f'<div class="keys keys-stacked">{keys}</div>')
    return f'            <li class="msg {who}" data-at="{m["at"]}"{when}>{"".join(parts)}</li>'


def render_install(c: dict) -> str:
    tabs = [("sqlite", c["tab_sqlite"]), ("postgres", c["tab_postgres"]), ("source", c["tab_source"])]
    buttons = "\n".join(
        f'              <button id="tab-{k}" role="tab" type="button" aria-selected="{"true" if i == 0 else "false"}" '
        f'aria-controls="panel-{k}" tabindex="{0 if i == 0 else -1}">{html.escape(label)}</button>'
        for i, (k, label) in enumerate(tabs)
    )
    panels = "\n".join(
        f'            <div id="panel-{k}" role="tabpanel" aria-labelledby="tab-{k}" class="code"{"" if i == 0 else " hidden"}>\n'
        f'              <button class="copy" type="button" data-copy-target="code-{k}" '
        f'data-copied-label="{html.escape(c["copied_label"])}">{html.escape(c["copy_label"])}</button>\n'
        f'              <pre tabindex="0"><code id="code-{k}">{html.escape(c[f"code_{k}"])}</code></pre>\n'
        f"            </div>"
        for i, (k, _) in enumerate(tabs)
    )
    return (
        f'            <div class="tabs" role="tablist" aria-label="{html.escape(c["nav_install"])}">\n{buttons}\n'
        f"            </div>\n{panels}"
    )


def render_page(lang: str) -> str:
    c = CONTENT[lang]
    ab = c["asset_base"]
    en_href = "./" if lang == "en" else "../"
    ru_href = "ru/" if lang == "en" else "./"
    en_current = ' aria-current="page"' if lang == "en" else ""
    ru_current = ' aria-current="page"' if lang == "ru" else ""

    stops_html = "\n".join(
        f'          <section class="stop" id="{key}">\n'
        f'            <div class="note">\n'
        f"              <h2>{html.escape(title)}</h2>\n"
        f"              <p>{html.escape(body)}</p>\n"
        f"            </div>\n"
        f"          </section>"
        for key, title, body in c["stops"]
    )
    chat_html = "\n".join(render_message(c, m) for m in c["chat"])
    steps = [f"          <li>{rich(step)}" for step in c["install_steps"]]
    steps[2] += "\n" + render_install(c) + "\n          "
    steps_html = "</li>\n".join(steps) + "</li>"
    faq_html = "\n".join(
        f"          <h3>{html.escape(q)}</h3>\n          <p>{html.escape(a)}</p>" for q, a in c["faqs"]
    )
    footer_links_html = "\n".join(
        f'      <a href="{html.escape(url)}">{html.escape(label)}</a>' for label, url in c["footer_links"]
    )

    return f"""<!DOCTYPE html>
<html lang="{c['lang']}" data-asset-base="{ab}">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <meta http-equiv="Content-Security-Policy" content="{CSP}">
  <meta name="color-scheme" content="dark light">
  <meta id="meta-theme-color" name="theme-color" content="#0b1017">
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
  <link rel="preload" as="font" type="font/woff2" href="{ab}fonts/alegreya-{"cyrillic" if lang == "ru" else "latin"}.woff2" crossorigin>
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
  <canvas id="world" aria-hidden="true"></canvas>
  <header class="top">
    <a class="brand" href="{en_href if lang == 'en' else ru_href}">
      <img src="{ab}favicon.svg" alt="" width="34" height="34">
      <span>Ironscribe</span>
    </a>
    <nav class="ribbons" aria-label="Primary">
      <a href="#tavern">{html.escape(c['nav_story'])}</a>
      <a href="#install">{html.escape(c['nav_install'])}</a>
      <a href="#faq">{html.escape(c['nav_faq'])}</a>
      <a href="{REPO_URL}">{html.escape(c['nav_github'])}</a>
    </nav>
    <nav class="lang" aria-label="Language">
      <a href="{en_href}" hreflang="en" lang="en"{en_current}>EN</a>
      <a href="{ru_href}" hreflang="ru" lang="ru"{ru_current}>RU</a>
    </nav>
    <button id="theme-toggle" class="medal" type="button" aria-pressed="false" aria-label="{html.escape(c['theme_label'])}" title="{html.escape(c['theme_label'])}"></button>
  </header>

  <main id="main">
    <section class="hero" id="hero">
      <h1>{html.escape(c['h1'])}</h1>
      <p>{html.escape(c['lead'])}</p>
      <a class="plate" href="#install">{html.escape(c['cta_primary'])}</a>
      <a class="hint" href="#tavern">{html.escape(c['hero_hint'])}</a>
    </section>

    <div class="journey">
      <div class="stops">
{stops_html}
      </div>
      <aside class="chat" aria-label="{html.escape(c['chat_label'])}">
        <header>
          <img src="{ab}favicon.svg" alt="" width="36" height="36">
          <p><b>{html.escape(c['chat_title'])}</b><span>{html.escape(c['chat_members'])}</span></p>
        </header>
        <div class="log">
          <ol>
{chat_html}
          </ol>
        </div>
      </aside>
    </div>

    <div class="tome">
      <section class="leaf" id="install">
        <h2>{html.escape(c['install_h2'])}</h2>
        <ol>
{steps_html}
        </ol>
      </section>
      <section class="leaf" id="faq">
        <h2>{html.escape(c['faq_h2'])}</h2>
{faq_html}
      </section>
    </div>
  </main>

  <footer class="bottom">
    <p>{html.escape(c['footer_note'])}</p>
    <nav aria-label="Footer">
{footer_links_html}
    </nav>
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
  <meta id="meta-theme-color" name="theme-color" content="#0b1017">
  <title>Page not found, Ironscribe</title>
  <link rel="icon" href="/ironscribe/favicon.ico" sizes="32x32">
  <link rel="icon" type="image/svg+xml" href="/ironscribe/favicon.svg" sizes="any">
  <script src="/ironscribe/theme-init.js"></script>
  <link rel="stylesheet" href="/ironscribe/styles.css">
</head>
<body>
  <main class="lost">
    <div class="note">
      <h1>This page is torn out</h1>
      <p>There is nothing at this address. На этой странице ничего нет.</p>
      <p><a href="/ironscribe/">Ironscribe in English</a><br><a href="/ironscribe/ru/" lang="ru">Ironscribe на русском</a></p>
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

> Ironscribe is an open-source Telegram bot for asynchronous D&D 5e games by Alexander Goncharov (websanya). Groups can host it on their own server. An AI Dungeon Master narrates scenes while a Rust engine rolls the dice, applies the rules, tracks turns and draws battle maps.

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
    lines = [f"# {c['title_clean']}", "", c["lead"], "", version_line, ""]
    for _, title, body in c["stops"]:
        lines.extend([f"## {title}", "", body, ""])
    lines.extend([f"## {c['install_h2']}", ""])
    lines.extend(f"{n}. {step}" for n, step in enumerate(c["install_steps"], 1))
    lines.extend(["", "```bash", c["code_sqlite"], "```", "", f"## {c['faq_h2']}", ""])
    for q, a in c["faqs"]:
        lines.extend([f"### {q}", "", a, ""])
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
