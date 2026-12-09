# Browser 3c contract

## 1. Tabs

- Maximum 16 tabs.
- Independent back/forward history per tab, maximum 64 pages.
- Closing the last tab opens a fresh fusionOS new-tab page.

## 2. URL bar

- Typing becomes an address or web search.
- Only `https://` addresses are accepted.
- Plain HTTP and other schemes are refused with a visible reason.

## 3. SearchProvider

- Exactly one configurable `SearchProvider`, as a trait or single constant.
- The current placeholder visibly says that search is unavailable.
- A code comment explains that the real provider is decided later.
- No other search path exists.

## 4. New-tab page

- A plain fusionOS new-tab page, branded only by fusionOS.
- No third-party logos, names, colours, or links.
- No environmental rationale.

## 5. Glass panel

- One floating five-layer glass panel using only fusionOS design tokens.
- Ripples on every tap.
- Colours, sizes, and timings come from Phase 2 tokens; no hard-coded values.

## 6. Input via UiEvent

- All input goes through the OS `UiEvent`.
- Swipe right on the page to go back.
- Swipe along the tab strip to switch tabs.
- Support at least Ctrl+T, Ctrl+W, Ctrl+L, Ctrl+R/F5, Ctrl+Tab, Alt+Left/Alt+Right, and Escape dismiss.

## 7. Commented, visibly unavailable placeholders

- Page rendering: no web engine yet.
- Page loading: no network stack yet.
- Backdrop blur: only the compositor can do it.
- No placeholder may silently succeed.

## 8. Removed-provider neutrality

- Remove every reference to the retired search provider from code, docs, and UI strings.
- No default retired-provider search URL, colours, name, environmental rationale, or popup-blocker exception.

## 9. CI guard

- Every CI job fails if the retired provider name appears case-insensitively anywhere in the repository, excluding `.git/`.
- The repository grep returns zero matches.

Suna is a showcase mode inside the Browser, not a separate app. It requires the network stack + TLS to function. Later features include real page rendering and a web engine.

<!-- Specification conflict: reproducing the retired provider's literal name in items 8–9 would violate the stricter zero-match repository guard, so those items describe it without naming it. -->

## 10. Preview persistence

In the Conductor preview the page runs in a sandboxed iframe without `allow-same-origin`, so reading `localStorage` throws a `SecurityError` and persistence is disabled; the page falls back to in-memory storage and stays fully usable for the session. To keep state across reloads, download the built HTML file and open it in a normal browser.
