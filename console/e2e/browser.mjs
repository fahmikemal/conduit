// The browser the console's end-to-end scripts drive, through Puppeteer: Chromium over CDP
// (CHROME_PATH) or Firefox over WebDriver BiDi (CONSOLE_BROWSER=firefox, FIREFOX_PATH,
// default /usr/bin/firefox).
import puppeteer from "puppeteer-core";

export const engine = process.env.CONSOLE_BROWSER === "firefox" ? "firefox" : "chrome";

export function launch() {
  if (engine === "firefox") {
    return puppeteer.launch({ browser: "firefox", executablePath: process.env.FIREFOX_PATH ?? "/usr/bin/firefox" });
  }
  if (!process.env.CHROME_PATH) throw new Error("set CHROME_PATH to a Chromium or Chrome binary");
  return puppeteer.launch({ executablePath: process.env.CHROME_PATH, args: ["--no-sandbox"] });
}

/**
 * Light or dark: the system preference where the protocol can emulate it (the console
 * follows it), otherwise a saved choice, which the console's theme script applies the same way.
 */
export async function useTheme(page, theme) {
  try {
    await page.emulateMediaFeatures([{ name: "prefers-color-scheme", value: theme }]);
  } catch {
    await page.evaluateOnNewDocument((t) => {
      try {
        localStorage.setItem("conduit.theme", t);
      } catch {
        /* storage blocked: the default theme stays */
      }
    }, theme);
  }
}
