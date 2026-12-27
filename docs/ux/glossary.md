# Relay copy glossary

One name for each thing and one verb for each action, in Turkish and English. Turkish copy always
uses "sen". English uses curly apostrophes (’).

## Things

| Thing | Türkçe | English | Notes |
| --- | --- | --- | --- |
| Claude Desktop | Claude uygulaması | the Claude app | Never "Desktop" or "Claude Desktop" on screen. The only exception is the technical details row in Settings, which names the product as "Claude Desktop". |
| The Claude app’s saved sign-in | Claude uygulaması girişi | Claude app sign-in | What a switch puts back into the Claude app. |
| The CLI sign-in Relay reads limits with | Limit okuma girişi | usage sign-in | Approved once in the browser. |
| A Relay account | hesap | account | "Profil" only where the Claude app account and the Relay profile must be told apart. |
| A switch backup | yedek | backup | |
| What a limit is called | limit | limit, quota | Never "kota" in Turkish. A window that is used up is "limit dolu" / "Limit doldu"; never "kotasız" (it reads as "unlimited"). |
| A 5-hour or weekly window | dönem | period | "5 saatlik dönem". |
| Claude Code tokens priced at API list prices | API karşılığı | API value | One name on every usage card, chart and tooltip; never "API değeri" or "Ücret karşılığı". |
| The prompt Relay copies to rebuild Code sidebar sections | talimat | recipe | "Talimatı kopyala"; never "tarif". |
| Starting a limit period ahead of work | önceden başlatma | early start | Never "ısıtma" / "warm-up" on screen. |
| A label Claude itself shows | Claude’s own words | Claude’s own words | Quoted exactly as Claude shows it, in both languages: “Auto-continue when limits reset”, “Auto”, “Manual”. |

## Sessions

| Thing | Türkçe | English | Notes |
| --- | --- | --- | --- |
| A conversation on the Sessions page | oturum | session | Page title: "Oturumlar" / "Sessions". |
| A project folder | proje | project | |
| A session's own copy of its project | çalışma kopyası | working copy | A git worktree that Relay makes for one session, on its own branch; never "worktree" on screen. |
| A session that does work another session's agent gave it | alt oturum | sub-session | Stands under the session that gave the work. On screen an agent "gives work" ("iş verir") to another. |
| A working copy's restore point | geri alma noktası | restore point | What Relay records of a working copy at the start and end of each turn; never "snapshot" or "checkpoint" on screen. |
| A git commit Relay makes on this Mac from Changes | commit | commit | The verb is "commit’le" / "commit" ("commit’lendi" / "Committed"); never "kaydet" / "save". |
| What git's index holds for the next commit | hazırlık alanı | staged changes | The actions are "hazırlık alanına al" / "stage" and "hazırlık alanından çıkar" / "unstage". |
| A session with no title yet | Başlıksız oturum | Untitled session | |
| The coding agent running a session | ajan | agent | |
| The model an agent runs | model | model | |
| How much thinking the model does | Düşünme düzeyi | Effort | |
| What an agent is allowed to do | Erişim | Access | Mode names are the same for every agent; what a mode does differs per agent and is said in the note under the name. "mod" is the Turkish word for "mode"; never "kip". "sandbox" stays "sandbox" in Turkish. |
| Access mode: read only | Salt okunur | Read only | |
| Access mode: ask first | Önce sor | Ask first | |
| Access mode: can edit | Düzenleyebilir | Can edit | |
| Access mode: automatic | Otomatik | Auto | |
| Access mode: full access | Tam erişim | Full access | Applies to one message. |
| Access mode: refuse | Sormadan reddet | Refuse without asking | |
| The Relay account a Claude session runs as | hesap | account | Label: "Hesap" / "Account". Stays with the session it started with. |
| A permission request from an agent | onay | approval | Label: "Onay" / "Approval". |
| A question from an agent | soru | question | Label: "Soru" / "Question". |
| A message waiting for the current turn | sıradaki mesaj | queued message | Label: "Sırada" / "Queued". |
| Unsent message text | Taslak | Draft | |
| One message and the agent’s reply | tur | turn | |
| A session stopped before finishing | Yarıda kaldı | Stopped midway | Banner: "Bu oturum yarıda kaldı" / "This session was stopped midway". |
| State mark: agent is running | Çalışıyor | Working | |
| State mark: waiting for approval | Onay bekliyor | Needs approval | |
| State mark: waiting for your reply | Yanıt bekliyor | Needs an answer | |
| State mark: unseen reply | Okunmadı | Unread | |
| State mark: turn failed | Başarısız | Failed | |

## Phone access

| Thing | Türkçe | English | Notes |
| --- | --- | --- | --- |
| Sessions from the owner's own phones | Telefon erişimi | Phone access | The Settings group and its switch. Never "uzak oturumlar" / "remote sessions": that was the CLI's old server. |
| A phone or tablet that may reach Relay | eşli cihaz | paired device | Paired by the owner with a one-time code; the CLI says it the same way. |
| Making a device paired | Cihaz eşle / Eşleştir | Pair a device / Pair | |
| The code that pairs one device | Tek kullanımlık kod | One-time code | On the phone's own screen: "Eşleştirme kodu" / "Pairing code". Ends after five minutes. |
| A project, session or Claude account a phone may see | Telefonlara açık | Open to phones | Everything starts closed; only the owner opens it. |
| A session that stays off phones in an open project | telefonlara kapalı | kept from phones / off phones | Sessions brought in from elsewhere start so. |
| Full access allowed for one device | Tam erişim kullanabilir | May use Full access | Off for every device until the owner turns it on. |
| Taking a device's access away | Kaldır | Remove | Its open pages stop at once. |
| This Mac's name in the tailnet | bu Mac’in adı | this Mac’s name | `machine.tailnet.ts.net`; "tailnet" stays "tailnet". |
| What a phone says for a sign-in to renew | Mac’inde yenile | Renew on your Mac | A phone never renews a sign-in. |
| The CLI's old phone server and its page | eski telefon sunucusu, eski telefon sayfası | the old phone server, the old phone page | Only in the one-time note in Settings → Phone access and the CLI's line that replaced `relay remote start`. |

## Actions

Each action keeps one name everywhere it appears: banners, the Accounts table and its ⋯ menu, the
account sheet, the panel and the usage card.

| Action | What it does | Türkçe | English |
| --- | --- | --- | --- |
| Switch | Restarts the Claude app on another account | Geç | Switch |
| Switch and continue | When the limit is reached, switches and continues the stopped Code conversations | Limit dolunca geç ve devam et (mode card: Limit dolunca) | Switch and continue when the limit is reached (mode card: When the limit is reached) |
| Add an account | Opens the add-account dialog | Hesap ekle | Add account |
| Open the Claude app | Brings the Claude app forward, or opens it | Claude uygulamasını aç | Open the Claude app |
| Renew the usage sign-in | Opens the browser sign-in for the CLI that reads limits | Limit okuma girişini yenile | Renew usage sign-in |
| First usage sign-in | The same, when the account has none yet | Limit okuma girişi yap | Sign in to read usage |
| Allow a renewal | Re-reads the saved usage sign-in and lets macOS ask for permission (no browser) | Yenilemeye izin ver | Allow renewal |
| Allow the Keychain | The same, when the Keychain is locked | Anahtarlık erişimine izin ver | Allow Keychain access |
| Refresh limits | Reads the limits again, never prompts | Limitleri yenile | Refresh limits |
| Save the Claude app sign-in | Saves the account open in the Claude app into a profile | Claude uygulaması girişini kaydet | Save Claude app sign-in |
| Renew the Claude app sign-in | Signs the Claude app in again and saves the new sign-in | Claude uygulaması girişini yenile… | Renew Claude app sign-in… |
| Restore the backup | Puts an interrupted switch back | Yedeği geri yükle | Restore backup |

## Statuses

The Accounts table, the Overview, the panel and the account sheet read one status per account
(`accountHealth`), so the same account never reads "Hazır" in one place and "Limit verisi eski" in
another.

| Status | Türkçe | English |
| --- | --- | --- |
| Limits read and current | Hazır | Ready |
| The last read failed or is old | Limit verisi eski | Usage data is out of date |
| The saved usage sign-in needs a renewal | Bağlantı yenilenmeli | Connection needs renewing |

While a read fails only because the usage service cannot be reached (no network, rate limited, down)
or the reading has grown old, the last figures stay until their window resets, marked as last known:
a leading "~" in the menu bar title and the tray menu ("~%94" / "~94%"), faded rings on a dashed
track in the panel, with "Limit verisi eski · 12 dk önce okundu" / "Usage data is out of date · read
12 min ago". A sign-in problem hides them.

## Phrases

| Avoid | Use |
| --- | --- |
| ilgi bekliyor | dikkat istiyor |
| en uygun önce | en uygunu üstte |
| Açılış 14:00 | 14:00’te açılır (a full window that opens again) |
| Sıfırlanma 14:00, 14:00’te sıfırlanır | 14:00’te yenilenir (a period that resets) |
| güncellendi 5 dk önce | 5 dk önce güncellendi |
| kota, kotasız | limit, limit dolu |
| ısıtma, ısıtır | önceden başlatma, önceden başlatır |
| tarif | talimat |
| API değeri, Ücret karşılığı | API karşılığı |
| Eski veri, Veri eski | Limit verisi eski |
| Claude’u aç, Claude’u öne getir | Claude uygulamasını aç |
| bağlantıyı kaydet (Claude app sign-in) | girişi kaydet, Claude uygulaması girişini kaydet |
| hf (week) | hafta |
