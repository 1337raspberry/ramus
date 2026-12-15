import { IconMusicNote, IconRidge } from "../components/Icons";
import { setStage, useStage } from "../lib/devicePosture";
import { haptic } from "../lib/haptics";

/** Two-way switch for what the stood-up half shows: album art or the
 * visualiser. */
export default function StageToggle() {
  const stage = useStage();
  const pick = (next: "art" | "visualizer") => {
    if (next === stage) return;
    haptic("pop");
    setStage(next);
  };
  return (
    <div className="stage-toggle" role="group" aria-label="Show on the upright screen">
      <button
        className={stage === "art" ? "active" : ""}
        aria-pressed={stage === "art"}
        aria-label="Album art"
        onClick={() => pick("art")}
      >
        <IconMusicNote size={16} />
      </button>
      <button
        className={stage === "visualizer" ? "active" : ""}
        aria-pressed={stage === "visualizer"}
        aria-label="Visualiser"
        onClick={() => pick("visualizer")}
      >
        <IconRidge size={16} />
      </button>
    </div>
  );
}
