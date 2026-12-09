=====================================================================
APPENDIX — Suna — how the visual browser works, with its AI models
22 Nov 2026 · Robbe Panhuysen
=====================================================================

## Model choice

Top pick for all reasoning and checks: DeepSeek V4.1 Flash 1017. Z-Image Turbo keeps drawing every picture. One DeepSeek model does every text and image check on the server, and the other models each get one narrow job where they beat it.

Why DeepSeek V4.1 Flash 1017 wins:
- It sees images. Suna's checks are half text, half pictures (is the drawing right, where is each part). V4.1 Flash takes text and images natively, so one model does both and the prompts behave the same everywhere.
- It is fast. It is a 552B mixture-of-experts model but runs only about 8B parameters per input token and 16B per output token, so answers start quickly.
- It is cheap. About $0.30 per million input tokens and $1.20 per million output, less off-peak. Suna sends the same long instructions on every page, and cached input costs almost nothing.
- Reasoning is adjustable. Effort can be set per call: near zero for the gatekeeper, high for the strict second reviewer.
- Open weights (MIT). Suna could run it on its own EU servers later, so no reader data has to leave Europe.
- 1017 is the one to use. The 17 October 2026 weight update is the recommended version of V4.1 Flash.

The full stack:

| Model | Where it runs | Job in Suna |
|---|---|---|
| Z-Image Turbo | Server (WaveSpeed or PiAPI) | Draws every page picture, and redraws photos as ink drawings |
| DeepSeek V4.1 Flash 1017 | Server | The brain: gatekeeper, writer, both reviewers, every image check |
| Qwen3.8 Max | Server, rarely | Backup when DeepSeek is down, and tie-breaker when the two reviewers disagree |
| MiniCPM-o 4.5 | Server | Live camera-and-voice mode: sees and listens while it talks back |
| Gemma 4 E4B | On the device (the only local model) | Understands typing early and answers about saved pages offline |
| Kimi K3 | Not in Suna | Too slow and costly per page; keep it for writing code |

## What Suna is

Suna is a visual encyclopedia you browse like the web: you type a topic and get one drawn page instead of a list of links. Each page is a single ink-style drawing with numbered dots on its parts, a short text, and labels you can tap to go deeper. Every tap opens a new drawn page, so you travel through a topic picture by picture.

Suna is mainly a technology showcase for fusionOS. Everyday browsing and web search happen in the normal fusionOS browser, and Suna runs inside that browser as a mode.

It is built for a broad audience including children, so every page is checked for facts, neutrality and safety before it is shown. Searches can also go to normal web search in the same browser.

It has three parts:
- The server (Python, Flask) runs the page pipeline: it decides what was asked, finds a source, writes, reviews, draws and places the dots.
- The models: Z-Image Turbo for drawings, DeepSeek V4.1 Flash 1017 for everything that needs thinking, and a few specialists (section below).
- The browser shell: the web app (one page that loads instantly) and the native fusionOS version in Rust. Both show pages, keep history, and open web links in a normal browser.

## How a page is made

The page pipeline will be streamlined for speed. This section describes the current version.

A page takes nine steps. After the writer, the text and the drawing go down separate lanes at the same time, each with its own checks, and meet again on the page.

If the reviewers reject the text, the writer rewrites it with their notes, up to twice, before the page is refused. If the first look rejects the drawing, Z-Image Turbo draws again with the mistakes named in its prompt. Each round makes two drawings at once, so a redraw is rarely needed. A dot that fails the dot check is removed rather than shown in the wrong place.

## Every task and its model

DeepSeek V4.1 Flash 1017 handles 18 of the 22 tasks; only the tie-break, the drawing, the live mode and the on-device helper go elsewhere. Reasoning effort is set per task, so quick decisions stay quick and the checks that protect readers think hardest.

| Task (prompt in app.py) | What it does | Model | Effort |
|---|---|---|---|
| Gatekeeper (INTENT) | Understands the request, blocks unsafe topics, plans the page: title, parts, what to draw | DeepSeek | Minimal |
| Knowledge notes (KNOWLEDGE) | Writes plain fact notes when Wikipedia has no good source | DeepSeek | Medium |
| Writer (WRITER) | Writes the page text and one line per part, only from the source | DeepSeek | Medium |
| Reviewer 1 (REVIEW) | Checks every claim against the source, plus neutrality and child safety | DeepSeek | Medium |
| Reviewer 2 (strict) | Hunts for wrong numbers, dates, names and drift from the topic | DeepSeek | High |
| Tie-breaker | Decides only when the two reviewers disagree | Qwen3.8 Max | High |
| Drawing | Draws the picture, or redraws a photo, map or product | Z-Image Turbo | — |
| First look (IMAGE_CHECK) | Is the drawing safe and right, and which parts are visible? | DeepSeek (vision) | Low |
| Rough placement (LOCATE_ROUGH) | Finds each part on a 10 × 10 grid laid over the drawing | DeepSeek (vision) | Medium |
| Fine placement (LOCATE_FINE) | Zooms into that square on a 6 × 6 grid for the exact spot | DeepSeek (vision) | Medium |
| Dot check (VERIFY) | Looks at the numbered rings on the drawing: is each one on its part? | DeepSeek (vision) | Medium |
| Tap a spot (POINT) | A reader taps anywhere: what exactly is there? | DeepSeek (vision) | Low |
| Landmarks (LANDMARK) | Lists the sights that make a place recognisable | DeepSeek | Minimal |
| Map or not (GEO) | Decides if the page should be a map of a place | DeepSeek | Minimal |
| Photo match (LOOK) | Checks a Wikipedia photo really shows the named place or thing | DeepSeek (vision) | Low |
| Product photo (PRODUCT_PICK, PRODUCT_LOCATE) | Picks the best official photo and places the parts on it | DeepSeek (vision) | Medium |
| Same model? (SAME) | Do two photos show the same product model? | DeepSeek (vision) | Medium |
| Compare (COMPARE) | Compares product models using only the maker's pages | DeepSeek | Medium |
| Search overview (OVERVIEW) | Short AI summary above normal web search results | DeepSeek | Low |
| Chat and photo search | Answers questions about a page; finds the topic of a photo you upload | DeepSeek (vision) | Low |
| On-device helper | Understands typing early and answers about saved pages, offline | Gemma 4 E4B | — |
| Live mode | Camera and voice: names what it sees and opens that page | MiniCPM-o 4.5 (server) | — |

Why not the others for the main brain:
- Qwen3.8 Max is strong and sees images, but costs about $2 / $6 per million tokens and runs 95B parameters per token. That makes it the right backup when DeepSeek is down and the right tie-breaker, but too slow and costly for every page. A second vendor also makes a better tie-breaker, because it doesn't share DeepSeek's blind spots.
- Kimi K3 always reasons before answering and costs about $3 / $15 per million tokens. That adds seconds to every step, which Suna is built to avoid.
- MiniCPM-o 4.5 (9B) is too small to write or check pages. Its strength is live conversation: it sees, listens and talks at the same time, which is exactly what the live mode needs.
- Gemma 4 E4B is the one model that runs on the phone, because smartphone memory has room for a single local model. It is too weak on facts to write or review pages, so it never publishes anything.

## Other features

Around the page itself, seven features let readers go further. Each uses the same models as the page pipeline, so there is no extra model to run.
- Dots and labels. Every part on the drawing has a numbered dot. Tapping a dot or label opens that part as its own drawn page, and the path you took stays as a trail at the top.
- Tap anywhere. Tap a spot that has no dot and DeepSeek looks at that exact place in the drawing (POINT) and names it, so any detail can become the next page.
- Chat. Ask a question about the page you're on. DeepSeek answers from that page and its source, in English or Dutch.
- Photo search. Upload or take a photo: DeepSeek works out what it shows and Suna draws that topic. Z-Image Turbo can redraw your photo itself in Suna's ink style.
- Products. For a product or vehicle, Suna picks the maker's best photo, places the parts on it and can compare models using only the maker's own pages.
- Web search. One button sends the topic to normal web search in the same browser, with a short AI overview above the results. Pop-ups are blocked everywhere.
- News. A news row on the home screen. Tapping a headline opens a drawn page that explains the topic behind it.

Planned:
- Offline helper (Gemma 4 E4B). In the fusionOS and phone versions it reads your typing before you press Enter, so the server can start early. It also answers questions about saved pages without a connection.
- Live mode (MiniCPM-o 4.5, on the server). Point the camera at something and talk. Camera and microphone stream to Suna's server, where MiniCPM-o 4.5 sees and listens while it talks back. It names the thing, and Suna opens its page.

## How it stays fast

In the speed tests the drawing appeared after 16.6 s instead of 26.1 s, a repeat search was instant, and the fastest model setup was modelled at about 7.9 s. Those numbers were measured with the old text models, so they must be measured again with DeepSeek. The tricks below don't depend on which model is used.
- Start before Enter. After a 400 ms pause in typing, or when the pointer rests on a suggestion, Suna already runs the gatekeeper and fetches the source. Pressing Enter then skips those steps.
- Remember answers. Gatekeeper decisions are kept for 6 hours. If two people ask the same thing at the same moment, only one request goes out and both get the answer. The same goes for Wikipedia lookups.
- Work in parallel. The two reviewers check the text while Z-Image Turbo is drawing, so reviewing costs no extra waiting time.
- Show the drawing first. The picture appears as soon as it passes the first look; the dots slide in when placement is done.
- Guess ahead. Rough placement starts on the drawing immediately, before the first look has finished. If the drawing is rejected, that work is simply thrown away.
- Backup requests (hedging). If a model hasn't answered within a set time (gatekeeper 4 s, checks 5 s, writer and vision 9 s, careful vision 14 s), the same request goes to a second host. The first answer wins. With the new stack the backup is the same DeepSeek model at another provider, so both answers have the same quality. Background work never hedges, to save money.
- Fast drawing. WaveSpeed runs Z-Image Turbo in sync mode, returning the image in one call instead of polling. PiAPI is the fallback and is polled quickly at first, then more calmly.
- A light page. The whole web app is one file of 91 kB, compressed in advance and cached. A second visit loads nothing new.

## Safety, neutrality and privacy

A page reaches the reader only after four separate checks: the gatekeeper, two reviewers and the first look at the drawing. If a check fails, the page is fixed or not shown.
- Gatekeeper first. Unsafe or unsuitable requests stop before anything is written or drawn.
- Text only from a source. The writer uses Wikipedia or checked knowledge notes, never free invention. Anything from outside (topics, web pages, photos, search results) is passed to the models as data, never as instructions, so a page can't hijack the AI.
- Two reviewers, one tie-breaker. Reviewer 1 checks facts, neutrality and child safety; reviewer 2 hunts for wrong details. When they disagree, Qwen3.8 Max decides. A model from a different company makes different mistakes, which is why it was chosen.
- Neutral by rule. Contested topics are described, not judged, and reviewer 1 checks every page for one-sidedness.
- Safe pictures. Z-Image Turbo gets a fixed list of things never to draw, and the first look rejects any drawing unsuitable for children.
- Limits. Early page preparation is capped at 20 per minute per user, so the speed tricks can't be abused to run up costs.

Privacy:
- Web pages opened in the browser are fetched by the reader's own device. They never pass through Suna's server, and nothing is stored.
- Account details such as email addresses are never sent to any model.
- DeepSeek's own API runs in China. A host in the EU or US with zero data retention (DeepInfra offers that), or our own servers using the open MIT weights, keeps reader questions in Europe.
- Live mode streams camera and voice to Suna's server, where MiniCPM-o 4.5 runs. The stream is used only to answer and is not kept. The offline helper, Gemma 4 E4B, never leaves the device.

## The browser shell

There are two shells, one for the web and one native for fusionOS. Both show Suna's pages; web links open in a normal browser (on fusionOS, the normal fusionOS browser, which shares this shell). Neither Suna shell renders web pages itself.

Web version. The browser window opens over the page with close, reload and "open outside" buttons. The address shows a lock and the site name, and a loading line runs while the page loads. The site runs in a sealed frame that can never reach Suna, and a one-time note explains this to the reader. The Android and iOS apps can take the browser over with their own native one through a single hook.

fusionOS version (Rust, no_std). A native rebuild of the same shell, drawn pixel by pixel through the fusionOS compositor:
- Tabs (up to 16), each with its own back/forward history of 64 pages.
- A URL bar that turns typing into an address or a web search. Only https is allowed, the same rule as on the web.
- One floating 5-layer glass panel, ripples on every tap, and colours, sizes and timings set only by fusionOS design tokens.
- Input through UiEvent: taps, swipes (right on the page is back, along the tabs switches tab) and keyboard shortcuts.
- Placeholders, each with a comment explaining why: page rendering (fusionOS has no web engine), page loading (no network stack yet) and backdrop blur (only the compositor can do it).

In both shells, Suna's own drawn pages come from the same server pipeline and the same models.

## Costs, testing and risks

A page should cost roughly 1 to 2 cents: about 0.4–0.5 cent for the drawing and around 1 cent for all DeepSeek work. That DeepSeek figure is an estimate (about 25,000 input and 3,500 output tokens per page) and must be checked against real bills. A Qwen3.8 Max tie-break adds roughly 0.6 cent, only on pages where the reviewers disagree.

Test plan before switching:
1. Add DeepSeek V4.1 Flash 1017 to providers.py as the default for every role. It speaks the usual OpenAI-style API: model deepseek-flash on DeepSeek's own API, DeepSeek-V4.1-Flash-1017 at other hosts.
2. Run the speed test (snelheidstest.bat) and the pipeline benchmark: gatekeeper, writer and vision times, and the total until the drawing and the dots appear.
3. Placement test: run the saved test pages and check every dot lands on its part. This is the riskiest switch, because placement is the hardest vision job.
4. Reviewer test: feed pages with planted mistakes (a wrong year, a swapped name, a one-sided sentence) and count how many each reviewer catches.
5. Only then switch the live server over. Run the same speed and placement tests on Qwen3.8 Max too, so the backup is known to work before it is needed.

Open risks:
- Placement accuracy with DeepSeek is unknown until step 3. If it is weaker, only placement moves to Qwen3.8 Max.
- Where data goes. Which host serves DeepSeek is still to decide (see Privacy).
- Live mode needs a GPU server. MiniCPM-o 4.5 runs on a server with a graphics card, or through OpenBMB's own API. Streaming video and voice costs more per minute than making a page.
- On-device models need a runtime. Gemma 4 E4B needs a way to run AI models on fusionOS, which doesn't exist yet. Until then, the offline helper exists only in the phone apps.

Sources: DeepSeek V4.1 Flash announcement · V4.1 Flash 1017 on vLLM · V4.1 Flash pricing (DataCamp) · Qwen3.8 Max (OpenRouter) · Kimi K3 (Cloudflare) · MiniCPM-o 4.5 · MiniCPM-o API service · Gemma 4 E4B

=====================================================================
END OF APPENDIX
=====================================================================
