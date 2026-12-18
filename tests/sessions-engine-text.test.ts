import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import type { Item, NoticeLevel } from "../shared/sessions";
import { tFor } from "../shared/i18n/translate";
import "../shared/i18n/catalogs/all";
import { engineText, noticeText } from "../src/sessions/lib/engine-text";

const en = tFor("en");
const tr = tFor("tr");

function notice(
  code: string,
  text: string,
  level: NoticeLevel = "warning",
): Extract<Item, { type: "notice" }> {
  return {
    id: "n1",
    threadId: "t1",
    seq: 1,
    turn: 1,
    status: "completed",
    type: "notice",
    level,
    code,
    text,
    createdAt: 0,
    updatedAt: 0,
  };
}

/** The `&str` constants of an engine source file, by name (read only, for the sentences). */
function engineConstants(file: string): Record<string, string> {
  const source = readFileSync(
    new URL(`../crates/relay-agents/src/${file}`, import.meta.url),
    "utf8",
  );
  const found: Record<string, string> = {};
  for (const match of source.matchAll(
    /const (\w+): &str =\s*"((?:[^"\\]|\\.)*)";/g,
  )) {
    found[match[1]] = match[2].replace(/\\u\{([0-9a-f]+)\}/gi, (_, hex) =>
      String.fromCodePoint(Number.parseInt(hex, 16)),
    );
  }
  return found;
}

test("every notice code the engine sends is worded by the page, in English and in Turkish", () => {
  const engine = engineConstants("engine/mod.rs");
  const codex = engineConstants("providers/codex.rs");
  const claude = engineConstants("providers/claude.rs");
  const messages = engineConstants("engine/messages.rs");
  const cases: Array<[Extract<Item, { type: "notice" }>, string, string]> = [
    [
      notice("held-hidden", messages.HELD_HIDDEN_TEXT),
      messages.HELD_HIDDEN_TEXT,
      "Telefondan gönderilen bir mesaj burada bekliyor ve çalışmıyor, çünkü bu oturum şu an telefonlara açık değil. Mesajı kaldır ya da oturumu telefonlara yeniden aç.",
    ],
    [
      notice("held-full", messages.HELD_FULL_TEXT),
      messages.HELD_FULL_TEXT,
      "Telefondan gönderilen bir mesaj tam erişim istiyor, ama o telefon şu an tam erişim kullanamıyor; bu yüzden mesaj burada bekliyor ve çalışmıyor. Mesajı kaldır ya da o telefonun tam erişim kullanmasına izin ver.",
    ],
    [
      notice("held-unchecked", messages.HELD_UNCHECKED_TEXT),
      messages.HELD_UNCHECKED_TEXT,
      "Telefondan gönderilen bir mesaj burada bekliyor ve çalışmıyor, çünkü Relay o telefonun hâlâ eşli olduğunu henüz denetleyemiyor. Telefon erişimi açılınca oturuma devam et ya da mesajı kaldır.",
    ],
    [
      notice("sender-gone", messages.SENDER_GONE_TEXT),
      messages.SENDER_GONE_TEXT,
      "Bekleyen bir mesajı gönderen telefon artık eşli değil, bu yüzden mesaj çalışmadı.",
    ],
    [
      notice("stopped", "Turn stopped.", "info"),
      "Turn stopped.",
      "Tur durduruldu.",
    ],
    [
      notice("not-allowed", "Queued message was not allowed to run."),
      "Queued message was not allowed to run.",
      "Sıradaki mesajın çalışmasına izin verilmedi.",
    ],
    [
      notice("compacted", "Context compacted.", "info"),
      "Earlier messages were compacted.",
      "Önceki mesajlar özetlendi.",
    ],
    [
      notice("held-resumer", messages.HELD_RESUMER_TEXT),
      messages.HELD_RESUMER_TEXT,
      "Bir telefon bu oturumun devam etmesini istedi, ama o telefon bekleyen mesajı şu an çalıştıramıyor; bu yüzden mesaj burada bekliyor. Oturuma bu bilgisayarda devam et ya da mesajı kaldır.",
    ],
    [
      notice("stop-left-running", codex.STOP_LEFT_RUNNING_TEXT),
      // The page writes the apostrophe as the glossary says.
      codex.STOP_LEFT_RUNNING_TEXT.replace(/'/g, "’"),
      "Codex bu oturumun başlattığı bir komutu hâlâ çalıştırıyor olabilir: Relay onu sonlandıramadı. Komut oturumun başlığında görünürse oradan durdur.",
    ],
    [
      notice("approval-not-delivered", claude.APPROVAL_NOT_DELIVERED_TEXT),
      claude.APPROVAL_NOT_DELIVERED_TEXT,
      "Relay yanıtını Claude Code’a iletemedi. Bu tur sürdükçe denemeye devam edecek.",
    ],
    [
      notice("approval-not-shown", engine.APPROVAL_NOT_SHOWN_TEXT),
      engine.APPROVAL_NOT_SHOWN_TEXT,
      "Ajan, tamamı gösterilemeyecek kadar büyük bir şey yapmak istedi; bu yüzden Relay sormadan reddetti. Büyük değişiklikleri sormadan yapabilmesi için bir mesajda “Düzenleyebilir” modunu seç.",
    ],
    [
      notice("approval-not-shown", engine.APPROVAL_EMPTY_TEXT),
      engine.APPROVAL_EMPTY_TEXT,
      "Ajan ne için olduğunu söylemeden izin istedi; bu yüzden Relay sormadan reddetti.",
    ],
    [
      notice("approval-not-shown", codex.NO_ALLOW_DECISION_TEXT),
      codex.NO_ALLOW_DECISION_TEXT,
      "Codex, izin vermenin hiçbir yolunu sunmayan bir onay istedi; bu yüzden Relay reddetti.",
    ],
    [
      notice("approval-not-shown", codex.FILE_CHANGE_NOT_SHOWN_TEXT),
      codex.FILE_CHANGE_NOT_SHOWN_TEXT,
      "Codex, dosyaları Relay’in tam olarak gösteremeyeceği bir şekilde değiştirmek istedi; bu yüzden Relay sormadan reddetti.",
    ],
    [
      notice("approval-not-shown", "A sentence the page has not seen."),
      "The agent asked for something Relay could not show you in full, so Relay refused it without asking.",
      "Ajan, Relay’in sana tam olarak gösteremediği bir şey istedi; bu yüzden Relay sormadan reddetti.",
    ],
  ];
  for (const [item, english, turkish] of cases) {
    assert.equal(noticeText(item, en, "codex"), english, item.code);
    assert.equal(noticeText(item, tr, "codex"), turkish, item.code);
  }
});

test("an import's notices name the thread's agent", () => {
  const imported = notice(
    "imported",
    "Earlier steps of this session are in Codex. This thread shows messages only up to here.",
    "info",
  );
  assert.equal(
    noticeText(imported, tr, "codex"),
    "Bu oturumun önceki adımları Codex içinde. Buraya kadar yalnızca mesajları gösteriliyor.",
  );
  // Without the thread at hand, the agent the engine named.
  assert.equal(
    noticeText(imported, en),
    "Earlier steps of this session are in Codex. Up to here, only its messages are shown.",
  );
  const unread = notice(
    "imported-unread",
    "The earlier messages of this session could not be read. They are still in Claude Code.",
  );
  assert.equal(
    noticeText(unread, tr, "claude"),
    "Bu oturumun önceki mesajları okunamadı. Mesajlar hâlâ Claude içinde.",
  );
  // A code the page does not know: the engine's text, as it came.
  assert.equal(
    noticeText(notice("context-high", "Context window is 85% full."), tr),
    "Context window is 85% full.",
  );
});

test("refused calls and failed turns the page knows are in its words; the rest stay as they came", () => {
  const cases: Array<[string, string]> = [
    ["Not found.", "Bulunamadı."],
    ["This question is no longer open.", "Bu soru artık açık değil."],
    [
      "That item is not waiting for an answer.",
      "Bu artık bir yanıt beklemiyor.",
    ],
    [
      "Sessions started elsewhere can be continued only on this computer.",
      "Başka yerde başlatılan oturumlara yalnızca bu bilgisayarda devam edilebilir.",
    ],
    [
      "This session is already a thread here (0123456789abcdef0123456789abcdef).",
      "Bu oturum zaten burada.",
    ],
    [
      "Message text must be between 1 and 20000 characters.",
      "Bir mesaj 1 ile 20.000 karakter arasında olabilir.",
    ],
    ["An image can be at most 10 MB.", "Bir görsel en fazla 10 MB olabilir."],
    [
      "Claude Code takes images of at most 5 MB.",
      "Bu ajan en fazla 5 MB görsel alıyor.",
    ],
    [
      "An image can be at most 8,192 pixels on a side.",
      "Bir görselin bir kenarı en fazla 8.192 piksel olabilir.",
    ],
    ["Antigravity does not take images.", "Bu ajan görsel almıyor."],
    [
      "This thread already holds 20 images that are not sent. Send or remove some first.",
      "Bu oturumda zaten gönderilmemiş 20 görsel var. Önce bazılarını gönder ya da kaldır.",
    ],
    ["Relay could not save this session.", "Relay bu oturumu kaydedemedi."],
    ["That is not a model name.", "Bu bir model adı değil."],
    ["That is not an effort level.", "Bu bir düşünme düzeyi değil."],
    [
      "Codex is still ending this session's previous turn. Try again in a moment.",
      "Codex bu oturumun önceki turunu hâlâ bitiriyor. Biraz sonra yeniden dene.",
    ],
    // `thread.resume` refuses with the held notice's sentence.
    [
      "A message sent from a phone waits here and does not run, because Relay cannot check yet that the phone is still paired. Continue the session once phone access is on, or remove it.",
      "Telefondan gönderilen bir mesaj burada bekliyor ve çalışmıyor, çünkü Relay o telefonun hâlâ eşli olduğunu henüz denetleyemiyor. Telefon erişimi açılınca oturuma devam et ya da mesajı kaldır.",
    ],
    [
      "Antigravity stopped because it reached the token limit (max_tokens).",
      "Antigravity token sınırına ulaştığı için durdu.",
    ],
    [
      "This image's file was changed after it was added, so it is not read.",
      "Bu görselin dosyası eklendikten sonra değişti; bu yüzden okunmuyor.",
    ],
    [
      "Antigravity did not say that it switched to the access mode you chose, so the turn did not start.",
      "Antigravity seçtiğin erişim moduna geçtiğini doğrulamadı; bu yüzden tur başlamadı.",
    ],
    [
      "The agent kept more unfinished output going at once than Relay holds, so the turn was stopped.",
      "Ajan aynı anda Relay’in tutabileceğinden fazla bitmemiş çıktı üretti; bu yüzden tur durduruldu.",
    ],
    [
      "A session can hold at most 50 waiting messages. Wait for some of them to run, or remove some.",
      "Bir oturumda en fazla 50 bekleyen mesaj olabilir. Bazılarının çalışmasını bekle ya da bazılarını kaldır.",
    ],
    [
      "Relay could not pass your answer to Codex, so nothing was allowed and the turn ended.",
      "Relay yanıtını Codex’e iletemedi; bu yüzden hiçbir şeye izin verilmedi ve tur sona erdi.",
    ],
    [
      "Relay could not pass your permission to Claude Code, so nothing was allowed and the turn ended.",
      "Relay verdiğin izni Claude Code’a iletemedi; bu yüzden hiçbir şeye izin verilmedi ve tur sona erdi.",
    ],
  ];
  for (const [engine, turkish] of cases) {
    assert.equal(engineText(engine, tr, "tr"), turkish, engine);
  }
  // In English the page keeps the engine's sentence where it reads well.
  assert.equal(
    engineText("This question is no longer open.", en, "en"),
    "This question is no longer open.",
  );
  // A sentence with an agent's own words, or a detail the page cannot word, is shown whole.
  for (const raw of [
    "Internal store error: database is locked.",
    "Could not start Claude Code: No such file or directory (os error 2)",
    "Antigravity stopped early (cancelled).",
    "The engine refused this image.",
  ]) {
    assert.equal(engineText(raw, tr, "tr"), raw);
  }
});

test("the engine's own constants are the sentences the page words", () => {
  const sources = {
    "engine/mod.rs": [
      "STORAGE_ERROR_TEXT",
      "LIVE_ITEMS_TEXT",
      "NOT_A_MODEL_TEXT",
      "NOT_AN_EFFORT_TEXT",
    ],
    "engine/messages.rs": [
      "RESUME_FULL_TEXT",
      "RESUME_CHANGED_TEXT",
      "QUEUE_FULL_TEXT",
      "FULL_NOT_ON_DEVICE_TEXT",
      "HELD_HIDDEN_TEXT",
      "HELD_FULL_TEXT",
      "HELD_UNCHECKED_TEXT",
      "HELD_FULL_CONFIRMED_TEXT",
      "HELD_RESUMER_TEXT",
    ],
    "engine/phone.rs": [
      "DATA_FOLDER_TEXT",
      "FOLDER_MOVED_TEXT",
      "INSIDE_DATA_FOLDER_TEXT",
      "PHONE_DATA_FOLDER_TEXT",
    ],
    "engine/answers.rs": ["NO_LONGER_OPEN_TEXT"],
    "engine/commands.rs": [
      "COMMANDS_TURN_RUNNING_TEXT",
      "COMMANDS_NOT_ENDED_TEXT",
    ],
    "engine/continuation.rs": [
      "NOT_AT_LIMIT_TEXT",
      "NOTHING_TO_CONTINUE_TEXT",
      "CONTINUE_GONE_TEXT",
      "CONTINUE_NOT_NEXT_TEXT",
      "CONTINUE_RETRY_GONE_TEXT",
      "CONTINUE_BUSY_TEXT",
    ],
    "engine/external.rs": [
      "DESKTOP_ONLY_TEXT",
      "NO_IMPORT_TEXT",
      "NOT_A_SESSION_TEXT",
    ],
    "engine/attachments.rs": ["OWNED_TEXT", "CHANGED_ON_DISK_TEXT"],
    "providers/claude.rs": [
      "MISSING_APPROVER_TEXT",
      "MISSING_ACCOUNT_TEXT",
      "ALLOW_NOT_DELIVERED_TEXT",
    ],
    "providers/codex.rs": [
      "ANSWER_NOT_DELIVERED_TEXT",
      "PREVIOUS_TURN_BUSY_TEXT",
      "COMMANDS_NOT_ENDED_TEXT",
    ],
    "providers/antigravity.rs": [
      "MODE_MISMATCH_TEXT",
      "UNKNOWN_ASK_MODE_TEXT",
      "MODE_UNCONFIRMED_TEXT",
    ],
  } as const;
  for (const [file, names] of Object.entries(sources)) {
    const constants = engineConstants(file);
    for (const name of names) {
      const sentence = constants[name];
      assert.ok(sentence, `${file}: ${name}`);
      assert.notEqual(engineText(sentence, tr, "tr"), sentence, name);
    }
  }
});

test("the notices and refusals of commands left running and of continuing at a renewal are in the owner's language", () => {
  const messages = engineConstants("engine/messages.rs");
  const continuation = engineConstants("engine/continuation.rs");
  const commands = engineConstants("engine/commands.rs");
  assert.equal(continuation.CONTINUE_FAILED_CODE, "continue-failed");

  const held = notice("held-full-confirmed", messages.HELD_FULL_CONFIRMED_TEXT);
  assert.equal(noticeText(held, en), messages.HELD_FULL_CONFIRMED_TEXT);
  assert.equal(
    noticeText(held, tr),
    "Tam erişimi bir telefondan onaylanan bir mesaj burada bekliyor ve çalışmıyor, çünkü o telefon şu an tam erişim kullanamıyor. Tam erişimi bu bilgisayarda onayla ya da mesajı kaldır.",
  );

  // The fixed start, then the reason as the engine's other refusals are worded.
  const failed = (reason: string) =>
    notice(
      continuation.CONTINUE_FAILED_CODE,
      `${continuation.CONTINUE_FAILED_TEXT} ${reason}`,
    );
  assert.equal(
    noticeText(failed(messages.RESUME_FULL_TEXT), en),
    `${continuation.CONTINUE_FAILED_TEXT} ${messages.RESUME_FULL_TEXT}`,
  );
  assert.equal(
    noticeText(failed(messages.RESUME_FULL_TEXT), tr, "codex", "tr"),
    "Bu oturum, limiti yenilendiğinde devam etmedi. Sıradaki mesaj tam erişim istiyor. Çalışması için tam erişimi yeniden onayla.",
  );
  assert.equal(
    noticeText(failed(messages.HELD_FULL_CONFIRMED_TEXT), tr, "codex", "tr"),
    "Bu oturum, limiti yenilendiğinde devam etmedi. Tam erişimi bir telefondan onaylanan bir mesaj burada bekliyor ve çalışmıyor, çünkü o telefon şu an tam erişim kullanamıyor. Tam erişimi bu bilgisayarda onayla ya da mesajı kaldır.",
  );
  // A reason the page does not know stays as the engine wrote it, after the page's start.
  assert.equal(
    noticeText(failed("Could not start Codex: os error 2"), tr, "codex", "tr"),
    "Bu oturum, limiti yenilendiğinde devam etmedi. Could not start Codex: os error 2",
  );
  // A text that does not start as the engine's: shown as it came.
  assert.equal(
    noticeText(notice("continue-failed", "Something else."), tr),
    "Something else.",
  );

  const refusals: Array<[string, string]> = [
    [
      commands.COMMANDS_TURN_RUNNING_TEXT,
      "Bu oturumda bir tur çalışıyor. Komutlarını sonlandırmak için turu durdur.",
    ],
    [
      continuation.NOT_AT_LIMIT_TEXT,
      "Bu oturum, ne zaman yenileneceğini söyleyen bir limitte durmadı.",
    ],
    [
      continuation.NOTHING_TO_CONTINUE_TEXT,
      "Bu oturumda devam etmeyi bekleyen bir şey yok.",
    ],
    [
      messages.HELD_FULL_CONFIRMED_TEXT,
      "Tam erişimi bir telefondan onaylanan bir mesaj burada bekliyor ve çalışmıyor, çünkü o telefon şu an tam erişim kullanamıyor. Tam erişimi bu bilgisayarda onayla ya da mesajı kaldır.",
    ],
  ];
  for (const [engine, turkish] of refusals) {
    assert.ok(engine, "an engine constant");
    assert.equal(engineText(engine, tr, "tr"), turkish, engine);
    assert.equal(engineText(engine, en, "en"), engine, engine);
  }
});

test("a continuation's new reasons, a refused end of the commands and the notice of a command a Stop left running are in the owner's language", () => {
  const messages = engineConstants("engine/messages.rs");
  const continuation = engineConstants("engine/continuation.rs");
  const commands = engineConstants("engine/commands.rs");
  const codex = engineConstants("providers/codex.rs");

  // A phone asked to go on and may not run the waiting message: worded as the other held
  // notices, by its code and as a sentence.
  const resumer = notice("held-resumer", messages.HELD_RESUMER_TEXT);
  const resumerTr =
    "Bir telefon bu oturumun devam etmesini istedi, ama o telefon bekleyen mesajı şu an çalıştıramıyor; bu yüzden mesaj burada bekliyor. Oturuma bu bilgisayarda devam et ya da mesajı kaldır.";
  assert.equal(noticeText(resumer, en), messages.HELD_RESUMER_TEXT);
  assert.equal(noticeText(resumer, tr), resumerTr);
  assert.equal(engineText(messages.HELD_RESUMER_TEXT, tr, "tr"), resumerTr);

  // The fixed start, then each new reason in the page's words.
  const start = "Bu oturum, limiti yenilendiğinde devam etmedi.";
  const reasons: Array<[string, string]> = [
    [
      continuation.CONTINUE_GONE_TEXT,
      "Çalıştıracağı mesaj artık sırada beklemiyor.",
    ],
    [
      continuation.CONTINUE_NOT_NEXT_TEXT,
      "Çalıştıracağı mesajın önünde artık başka bir mesaj bekliyor.",
    ],
    [
      continuation.CONTINUE_RETRY_GONE_TEXT,
      "Turu limite takılan mesaj artık en son çalışan mesaj değil.",
    ],
    [continuation.CONTINUE_BUSY_TEXT, "Oturum zaten çalışıyordu."],
  ];
  for (const [reason, turkish] of reasons) {
    assert.ok(reason, "an engine constant");
    const failed = notice(
      continuation.CONTINUE_FAILED_CODE,
      `${continuation.CONTINUE_FAILED_TEXT} ${reason}`,
    );
    assert.equal(noticeText(failed, tr, "codex", "tr"), `${start} ${turkish}`);
    assert.equal(
      noticeText(failed, en, "codex", "en"),
      `${continuation.CONTINUE_FAILED_TEXT} ${reason}`,
    );
  }

  // `thread.stopCommands` when the commands could not be ended.
  const refusals: Array<[string, string]> = [
    [
      codex.COMMANDS_NOT_ENDED_TEXT,
      "Relay bu oturumun Codex’te çalışır bıraktığı komutları sonlandıramadı.",
    ],
    [
      commands.COMMANDS_NOT_ENDED_TEXT,
      "Relay bu oturumun çalışır bıraktığı komutları sonlandıramadı.",
    ],
  ];
  assert.notEqual(
    codex.COMMANDS_NOT_ENDED_TEXT,
    commands.COMMANDS_NOT_ENDED_TEXT,
  );
  for (const [refusal, turkish] of refusals) {
    assert.ok(refusal, "an engine constant");
    assert.equal(engineText(refusal, tr, "tr"), turkish);
    assert.equal(engineText(refusal, en, "en"), refusal);
  }

  // A Stop that left a command running: the engine no longer says the shared server ends it
  // later, and the page says what the engine says.
  assert.equal(
    codex.STOP_LEFT_RUNNING_TEXT,
    "Codex may still be running a command this session started: Relay could not end it. Stop it from the session's header when it shows there.",
  );
  assert.equal(
    noticeText(notice("stop-left-running", codex.STOP_LEFT_RUNNING_TEXT), en),
    "Codex may still be running a command this session started: Relay could not end it. Stop it from the session’s header when it shows there.",
  );
});
