import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

const SEASONS = ["WINTER", "SPRING", "SUMMER", "FALL"] as const;
type Season = (typeof SEASONS)[number];

interface AnilistMedia {
  id: number;
  title: string;
  cover_image: string | null;
  episodes: number | null;
  format: string | null;
  average_score: number | null;
}

function currentSeason(): { season: Season; year: number } {
  const now = new Date();
  const month = now.getMonth() + 1;
  const year = now.getFullYear();
  if (month === 12) return { season: "WINTER", year: year + 1 };
  if (month <= 2) return { season: "WINTER", year };
  if (month <= 5) return { season: "SPRING", year };
  if (month <= 8) return { season: "SUMMER", year };
  return { season: "FALL", year };
}

function shiftSeason(season: Season, year: number, delta: number): { season: Season; year: number } {
  let index = SEASONS.indexOf(season) + delta;
  let newYear = year;
  while (index < 0) {
    index += 4;
    newYear -= 1;
  }
  while (index > 3) {
    index -= 4;
    newYear += 1;
  }
  return { season: SEASONS[index], year: newYear };
}

function seasonLabel(season: Season): string {
  return season.charAt(0) + season.slice(1).toLowerCase();
}

function Seasons() {
  const [{ season, year }, setPeriod] = useState(currentSeason());
  const [media, setMedia] = useState<AnilistMedia[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError("");
    invoke<AnilistMedia[]>("get_anilist_season", { season, year })
      .then((result) => {
        if (!cancelled) setMedia(result);
      })
      .catch((e) => {
        if (!cancelled) setError(String(e));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [season, year]);

  return (
    <div>
      <div className="season-header">
        <button onClick={() => setPeriod(shiftSeason(season, year, -1))}>◀</button>
        <h2>
          {seasonLabel(season)} {year}
        </h2>
        <button onClick={() => setPeriod(shiftSeason(season, year, 1))}>▶</button>
      </div>

      {loading && <p>Loading...</p>}
      {error && <p>Failed to load: {error}</p>}

      {!loading && !error && (
        <div className="season-grid">
          {media.map((item) => (
            <div className="season-card" key={item.id}>
              {item.cover_image && <img src={item.cover_image} alt={item.title} />}
              <div className="season-card-title">{item.title}</div>
              <div className="season-card-meta">
                {[item.format, item.episodes ? `${item.episodes} eps` : null, item.average_score ? `${item.average_score}%` : null]
                  .filter(Boolean)
                  .join(" · ")}
              </div>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

export default Seasons;
