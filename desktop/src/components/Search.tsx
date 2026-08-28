import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import AnimeEditDialog from "./AnimeEditDialog";

interface SearchResult {
  anilist_id: number | null;
  mal_id: number | null;
  kitsu_id: number | null;
  title: string;
  cover_image: string | null;
  episodes: number | null;
  format: string | null;
  average_score: number | null;
}

function resultKey(item: SearchResult): string {
  return `${item.anilist_id ?? ""}-${item.mal_id ?? ""}-${item.kitsu_id ?? ""}-${item.title}`;
}

function Search() {
  const [query, setQuery] = useState("");
  const [results, setResults] = useState<SearchResult[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [selected, setSelected] = useState<SearchResult | null>(null);

  useEffect(() => {
    const trimmed = query.trim();
    if (!trimmed) {
      setResults([]);
      setLoading(false);
      setError("");
      return;
    }
    let cancelled = false;
    setLoading(true);
    setError("");
    const handle = setTimeout(() => {
      invoke<SearchResult[]>("search_anime", { query: trimmed })
        .then((result) => {
          if (!cancelled) setResults(result);
        })
        .catch((e) => {
          if (!cancelled) setError(String(e));
        })
        .finally(() => {
          if (!cancelled) setLoading(false);
        });
    }, 400);
    return () => {
      cancelled = true;
      clearTimeout(handle);
    };
  }, [query]);

  return (
    <div>
      <h2>Search</h2>
      <p className="settings-hint">
        Searches AniList, MyAnimeList, and Kitsu at once — no single site's catalog is complete. Click a result
        to add it to your list.
      </p>

      <input
        type="text"
        className="anime-search-input"
        placeholder="Search for anime…"
        value={query}
        onChange={(e) => setQuery(e.target.value)}
      />

      {loading && <p>Searching...</p>}
      {error && <p>Failed to search: {error}</p>}
      {!loading && !error && query.trim() && results.length === 0 && <p>No results.</p>}

      {!loading && !error && (
        <div className="season-grid">
          {results.map((item) => (
            <div className="season-card" key={resultKey(item)} onClick={() => setSelected(item)} role="button">
              {item.cover_image && <img src={item.cover_image} alt={item.title} />}
              <div className="season-card-title">{item.title}</div>
              <div className="season-card-meta">
                {[
                  item.format,
                  item.episodes ? `${item.episodes} eps` : null,
                  item.average_score ? `${item.average_score}%` : null,
                ]
                  .filter(Boolean)
                  .join(" · ")}
              </div>
            </div>
          ))}
        </div>
      )}

      {selected && (
        <AnimeEditDialog
          title={selected.title}
          anilistId={selected.anilist_id ?? undefined}
          malId={selected.mal_id ?? undefined}
          kitsuId={selected.kitsu_id ?? undefined}
          coverImage={selected.cover_image}
          format={selected.format}
          episodesTotal={selected.episodes}
          onClose={() => setSelected(null)}
          onSaved={() => setSelected(null)}
        />
      )}
    </div>
  );
}

export default Search;
