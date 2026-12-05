import { describe, expect, it, vi, beforeEach } from "vitest";

const mocks = vi.hoisted(() => ({
  fetchLoginCaptcha: vi.fn(),
  login: vi.fn(),
  loginViaBrowser: vi.fn(),
}));

vi.mock("./octopHttp", async (importOriginal) => {
  const original = await importOriginal<typeof import("./octopHttp")>();
  return {
    ...original,
    fetchLoginCaptcha: mocks.fetchLoginCaptcha,
    login: mocks.login,
  };
});

vi.mock("./tauriApi", () => ({
  tauriApi: { loginViaBrowser: mocks.loginViaBrowser },
}));

describe("loginWithCaptcha", () => {
  beforeEach(() => {
    vi.resetModules();
    mocks.fetchLoginCaptcha.mockReset();
    mocks.login.mockReset();
    mocks.loginViaBrowser.mockReset();
  });

  it("uses the plain credential login when the provider is slider", async () => {
    mocks.fetchLoginCaptcha.mockResolvedValue({ provider: "slider" });
    mocks.login.mockResolvedValue({ access_token: "tok", expires_in: 3600 });

    const { loginWithCaptcha } = await import("./loginFlow");
    await expect(
      loginWithCaptcha("https://h.example", "u", "p"),
    ).resolves.toEqual({ accessToken: "tok", viaBrowser: false });
    expect(mocks.loginViaBrowser).not.toHaveBeenCalled();
  });

  it("falls back to the login window when the probe fails to detect a provider", async () => {
    mocks.fetchLoginCaptcha.mockResolvedValue({ provider: "slider" });
    mocks.login.mockRejectedValueOnce(
      new (await import("./octopHttp")).OctopHttpError(
        400,
        '{"error":{"code":"CAPTCHA_REQUIRED","message":"required"}}',
      ),
    );
    mocks.loginViaBrowser.mockResolvedValue("browser-token");

    const { loginWithCaptcha } = await import("./loginFlow");
    await expect(
      loginWithCaptcha("https://h.example", "u", "p"),
    ).resolves.toEqual({ accessToken: "browser-token", viaBrowser: true });
  });

  it("opens the login window directly for a strong provider", async () => {
    mocks.fetchLoginCaptcha.mockResolvedValue({
      provider: "turnstile",
      siteKey: "0xsite",
    });
    mocks.loginViaBrowser.mockResolvedValue("browser-token");

    const { loginWithCaptcha } = await import("./loginFlow");
    await expect(
      loginWithCaptcha("https://h.example", "u", "p"),
    ).resolves.toEqual({ accessToken: "browser-token", viaBrowser: true });
    expect(mocks.login).not.toHaveBeenCalled();
  });

  it("never opens a window for a non-interactive caller", async () => {
    mocks.fetchLoginCaptcha.mockResolvedValue({ provider: "turnstile" });

    const { loginWithCaptcha, LoginNeedsInteractionError } =
      await import("./loginFlow");
    await expect(
      loginWithCaptcha("https://h.example", "u", "p", { interactive: false }),
    ).rejects.toBeInstanceOf(LoginNeedsInteractionError);
    expect(mocks.loginViaBrowser).not.toHaveBeenCalled();
  });

  it("treats an unreachable captcha probe as slider", async () => {
    mocks.fetchLoginCaptcha.mockRejectedValue(new Error("offline"));
    mocks.login.mockResolvedValue({ access_token: "tok", expires_in: 3600 });

    const { loginWithCaptcha, probeCaptcha } = await import("./loginFlow");
    await expect(probeCaptcha("https://h.example")).resolves.toBeNull();
    await expect(
      loginWithCaptcha("https://h.example", "u", "p"),
    ).resolves.toEqual({ accessToken: "tok", viaBrowser: false });
  });
});
