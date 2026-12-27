import type { Settings, Theme } from "../core/core";

/** The theme that stands in for one that isn't there (`DEFAULT_DARK` in `studio-core`). */
const DEFAULT_THEME = "catppuccin-mocha";

/** The settings after the theme `from` got the name `to`, or after `to` took its place. */
export function withThemeInstead(settings: Settings, from: string, to: string): Settings {
  const instead = (name: string) => (name === from ? to : name);
  return {
    ...settings,
    theme: instead(settings.theme),
    light_theme: instead(settings.light_theme),
    dark_theme: instead(settings.dark_theme),
  };
}

/** The theme with this name. Settings can have a name that no theme has: then it's the default one. */
export function themeNamed(themes: Theme[], name: string): Theme {
  return (themes.find((theme) => theme.name === name) ?? themes.find((theme) => theme.name === DEFAULT_THEME))!;
}

/** The name of the theme in use: the chosen one, or the one for the system's appearance now. */
export function themeInUse(settings: Settings, systemDark: boolean): string {
  if (!settings.follow_system) return settings.theme;
  return systemDark ? settings.dark_theme : settings.light_theme;
}

/**
 * The settings with this theme chosen. While the system is followed there are two, and a dark theme
 * is the choice for dark, a light one for light.
 */
export function withTheme(settings: Settings, theme: Theme): Settings {
  if (!settings.follow_system) return { ...settings, theme: theme.name };
  return theme.dark ? { ...settings, dark_theme: theme.name } : { ...settings, light_theme: theme.name };
}

/** Follows the system from now on, or stops: the theme in use then stays if it fits. */
export function withFollowSystem(settings: Settings, follow: boolean, themes: Theme[], systemDark: boolean): Settings {
  if (!follow) return { ...settings, follow_system: false, theme: themeInUse(settings, systemDark) };
  const current = themes.find((theme) => theme.name === settings.theme);
  const following = { ...settings, follow_system: true };
  return current ? withTheme(following, current) : following;
}

/** The theme after the one in use. While the system is followed, only those for its appearance now. */
export function nextTheme(themes: Theme[], settings: Settings, systemDark: boolean): Theme | undefined {
  const fitting = settings.follow_system ? themes.filter((theme) => theme.dark === systemDark) : themes;
  const now = fitting.indexOf(themeNamed(themes, themeInUse(settings, systemDark)));
  return fitting[(now + 1) % fitting.length];
}
