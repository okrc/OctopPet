/**
 * One login entry point for every caller in the app.
 *
 * Octop can require a captcha before a password login is accepted. When a
 * "strong" provider is active, `POST /api/auth/login` rejects the request with
 * `CAPTCHA_REQUIRED` unless a `captcha_token` accompanies the credentials.
 *
 * The token cannot be minted inside the pet: Turnstile/hCaptcha/reCAPTCHA bind
 * their widget to the hostname of the page rendering it, and a Tauri webview is
 * served from `tauri.localhost`, which no operator registered with the vendor.
 * So we ask the server which provider is active, and when a token is required we
 * hand the sign-in over to the server's own `/login` page (where the widget runs
 * on the right hostname) and take the resulting JWT back.
 */
import {
  captchaNeedsToken,
  fetchLoginCaptcha,
  isCaptchaError,
  login,
  type LoginCaptcha,
} from "./octopHttp";
import { tauriApi } from "./tauriApi";

export type LoginOutcome = {
  accessToken: string;
  /** True when the sign-in had to be finished on the server's login page. */
  viaBrowser: boolean;
};

export class LoginNeedsInteractionError extends Error {
  constructor(message = "请在弹出的登录窗口完成登录") {
    super(message);
    this.name = "LoginNeedsInteractionError";
  }
}

/**
 * Whether this server wants a captcha token at all.
 *
 * Any probe failure is reported as "no captcha": the plain credential login is
 * still attempted, and a genuine captcha requirement surfaces as
 * `CAPTCHA_REQUIRED` on that call.
 */
export async function probeCaptcha(
  baseUrl: string,
): Promise<LoginCaptcha | null> {
  try {
    return await fetchLoginCaptcha(baseUrl);
  } catch {
    return null;
  }
}

export async function captchaRequired(baseUrl: string): Promise<boolean> {
  return captchaNeedsToken(await probeCaptcha(baseUrl));
}

async function browserLogin(baseUrl: string): Promise<string> {
  if (!tauriApi.loginViaBrowser) {
    throw new Error("当前环境不支持验证码登录窗口");
  }
  const token = await tauriApi.loginViaBrowser(baseUrl);
  if (!token) throw new Error("登录未返回凭证");
  return token;
}

/**
 * Sign in, falling back to the server's login page when a captcha is required.
 *
 * `interactive` is false for background renewals (the 401 retry path): a captcha
 * must not pop a window open on its own, so those callers are told to send the
 * user back to settings.
 */
export async function loginWithCaptcha(
  baseUrl: string,
  username: string,
  password: string,
  options: { interactive?: boolean } = {},
): Promise<LoginOutcome> {
  const interactive = options.interactive ?? true;
  const needsCaptcha = await captchaRequired(baseUrl);

  if (!needsCaptcha) {
    try {
      const result = await login(baseUrl, username, password);
      return { accessToken: result.access_token, viaBrowser: false };
    } catch (error) {
      // The provider changed between the probe and the request.
      if (!isCaptchaError(error)) throw error;
      if (!interactive) throw new LoginNeedsInteractionError();
    }
  }

  if (!interactive) throw new LoginNeedsInteractionError();
  return { accessToken: await browserLogin(baseUrl), viaBrowser: true };
}
