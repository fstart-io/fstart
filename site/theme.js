(() => {
  const key = "mdbook-theme";
  const lightThemes = new Set(["light", "rust"]);
  const media = matchMedia("(prefers-color-scheme: dark)");
  const root = document.documentElement;
  const read = () => {
    try {
      return localStorage.getItem(key);
    } catch {
      return null;
    }
  };
  const apply = () => {
    const saved = read();
    root.dataset.theme = (saved ? !lightThemes.has(saved) : media.matches) ? "dark" : "light";
  };
  apply();
  media.addEventListener("change", apply);
  addEventListener("storage", apply);
  addEventListener("click", (event) => {
    if (!event.target.closest(".theme")) return;
    const nextDark = root.dataset.theme !== "dark";
    try {
      localStorage.setItem(key, nextDark ? "coal" : "light");
    } catch {
      // Ignore storage errors in private browsing.
    }
    root.dataset.theme = nextDark ? "dark" : "light";
  });
})();
