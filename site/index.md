# Ironscribe, a Telegram bot for D&D 5e with an AI Dungeon Master

An AI Dungeon Master tells the story. Code rolls the dice. Nobody has to be online at the same time.

Version 0.15.0, released 2026-12-21. Source repository at https://github.com/websanya/ironscribe.

## Talk all you like. The bot waits.

Plan, argue, send memes. Ironscribe only hears commands, button taps and replies to its own messages. When your hero is ready to act, reply to the scene.

## Know the risk before you roll

First you see the check, the difficulty and the price of failure. Then code rolls the die and shows the math. The AI never touches the result.

## At a fork, the party votes

Whoever is around decides, so a quiet friend can't block the road. This party is split. Break the tie in the chat.

## Busy friends don't stop the story

A turn stays open for 12 hours by default and closes early once everyone has acted. Miss one and your hero is not punished. Send /resume for a short recap.

## Fights happen on a grid

Distance, cover and line of sight follow the 5e rules. Send /map and the bot draws the battlefield in the chat.

## Not every ending is kind

Choose a tone at the start: Classic, Grim or Brutal. The darker it is, the more often the story hides an ugly truth.

## Set up your table

1. Create a bot with @BotFather. Leave Group Privacy on.
2. Get an API key for a model with tool calling: OpenRouter, Google AI Studio, OpenAI, or your own Ollama.
3. Start the server and fill in `.env` with the token and the key.
4. Add the bot to your group and send `/new_oneshot`.

```bash
git clone https://github.com/websanya/ironscribe.git
cd ironscribe
cp .env.example .env
# Set TELEGRAM_BOT_TOKEN, LLM_BASE_URL, LLM_API_KEY, LLM_MODEL_DM
docker compose --profile sqlite up -d
```

## Before the first roll

### Which language does it play in?

Russian. The Dungeon Master and the menus speak Russian for now, so the chat on this page is a translation.

### Does it read every message in our group?

No. With Group Privacy on, Telegram only sends the bot commands, button taps and replies to its own messages.

### Can the AI fudge a roll or a hero's health?

No. Dice are rolled in Rust, and changes to health and items are checked by the engine.

### Can I bring my own character?

Yes, as JSON from Foundry VTT or D&D Beyond. Or send /join and pick a ready fighter, rogue, cleric or wizard.

### What does it cost?

The bot is free and open source. You pay your model provider for the tokens, or nothing if you run a local model.
