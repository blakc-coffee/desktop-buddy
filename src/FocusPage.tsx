import { useEffect, useMemo, useState, type FormEvent } from "react";
import { call } from "./bridge";

type Rules = { mode: "block" | "allow"; apps: string[]; sites: string[] };
type App = { exe: string; name: string };

/** Focus page: what focus mode minimizes (apps) and blocks (sites) while a focus timer runs. */
export default function FocusPage() {
  const [rules, setRules] = useState<Rules | null>(null);
  const [apps, setApps] = useState<App[]>([]);
  const [filter, setFilter] = useState("");
  const [site, setSite] = useState("");
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");

  useEffect(() => {
    Promise.all([call<Rules>("focus_settings"), call<App[]>("focus_apps")])
      .then(([saved, found]) => {
        setRules(saved);
        setApps(found);
      })
      .catch((e) => setError(String(e)));
  }, []);

  async function save(next: Rules) {
    setRules(next);
    setError("");
    try {
      setRules(await call<Rules>("save_focus", { rules: next }));
    } catch (e) {
      setError(String(e));
    }
  }
  async function quickSet(name: string) {
    try {
      setRules(await call<Rules>("focus_quick_set", { name }));
      setNotice(`Added the ${name} set.`);
    } catch (e) {
      setError(String(e));
    }
  }
  async function start(minutes: number) {
    try {
      await call("start_focus_session", { minutes });
      setNotice(`Focus started · ${minutes} min. Kitty's clock is running.`);
    } catch (e) {
      setError(String(e));
    }
  }
  function addSite(event: FormEvent) {
    event.preventDefault();
    if (!rules || !site.trim()) return;
    void save({ ...rules, sites: [...rules.sites, site.trim()] });
    setSite("");
  }

  const listed = useMemo(() => new Set(rules?.apps ?? []), [rules]);
  const shown = apps.filter(
    (app) =>
      !filter.trim() ||
      app.name.toLowerCase().includes(filter.trim().toLowerCase()) ||
      app.exe.includes(filter.trim().toLowerCase()),
  );

  if (!rules)
    return error ? (
      <p role="alert">{error}</p>
    ) : (
      <p role="status">Loading focus settings…</p>
    );
  const verb = rules.mode === "allow" ? "Allow" : "Block";
  return (
    <div className="focus-page">
      {error && <p role="alert">{error}</p>}
      {notice && <p role="status">{notice}</p>}
      <section className="settings-section">
        <h2>Start</h2>
        <p className="explanation">
          Focus mode runs while a focus timer runs: from Kitty's clock, a to-do, or here.
          Stopping the timer ends it.
        </p>
        <div className="button-row">
          <button className="small-button" onClick={() => void start(25)}>
            Start 25 min focus
          </button>
          <button className="small-button" onClick={() => void start(50)}>
            Start 50 min focus
          </button>
        </div>
      </section>
      <section className="settings-section">
        <h2>Mode</h2>
        <div className="tabs" role="group" aria-label="Focus mode">
          {(["block", "allow"] as const).map((mode) => (
            <button
              key={mode}
              aria-pressed={rules.mode === mode}
              className={rules.mode === mode ? "active" : ""}
              onClick={() => void save({ ...rules, mode })}
            >
              {mode === "block" ? "Block list" : "Allow list"}
            </button>
          ))}
        </div>
        <p className="explanation">
          {rules.mode === "block"
            ? "Apps you tick are minimized during focus."
            : "Every app you don't tick is minimized during focus. Buddy and Windows itself are always allowed."}
        </p>
      </section>
      <section className="settings-section">
        <h2>Apps</h2>
        <label>
          Find an app
          <input value={filter} onChange={(e) => setFilter(e.target.value)} placeholder="discord" />
        </label>
        <ul className="focus-apps">
          {shown.map((app) => (
            <li key={app.exe}>
              <label>
                <input
                  type="checkbox"
                  aria-label={`${verb} ${app.name}`}
                  checked={listed.has(app.exe)}
                  onChange={() =>
                    void save({
                      ...rules,
                      apps: listed.has(app.exe)
                        ? rules.apps.filter((exe) => exe !== app.exe)
                        : [...rules.apps, app.exe],
                    })
                  }
                />
                <span>{app.name}</span>
                <code>{app.exe}</code>
              </label>
            </li>
          ))}
          {!shown.length && <li className="explanation">Open the app once so it appears here.</li>}
        </ul>
      </section>
      <section className="settings-section">
        <h2>Websites</h2>
        <form className="button-row" onSubmit={addSite}>
          <label className="grow">
            Website to block
            <input value={site} onChange={(e) => setSite(e.target.value)} placeholder="youtube.com" />
          </label>
          <button className="small-button">Add site</button>
        </form>
        <ul className="focus-sites">
          {rules.sites.map((host) => (
            <li key={host}>
              <code>{host}</code>
              <button
                className="text-button"
                aria-label={`Remove ${host}`}
                onClick={() => void save({ ...rules, sites: rules.sites.filter((s) => s !== host) })}
              >
                Remove
              </button>
            </li>
          ))}
        </ul>
        <p className="explanation">
          Sites are blocked in Chrome and Edge through the Buddy browser helper, only while focus is on.
        </p>
      </section>
      <section className="settings-section">
        <h2>Quick sets</h2>
        <div className="button-row">
          {["social", "video", "games"].map((name) => (
            <button
              key={name}
              className="small-button"
              aria-label={`Add ${name[0].toUpperCase() + name.slice(1)} set`}
              onClick={() => void quickSet(name)}
            >
              {name[0].toUpperCase() + name.slice(1)}
            </button>
          ))}
        </div>
      </section>
    </div>
  );
}
