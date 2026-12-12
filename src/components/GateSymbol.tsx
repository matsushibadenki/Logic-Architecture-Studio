import { NODE_WIDTH, wireWidth } from "../nodeAppearance";
import type { Kind } from "../types";
// Same normalized outlines as unge-render/src/gates.rs. Port geometry is unchanged.
export function hasSchematicSymbol(kind: Kind) {
  return [
    "and",
    "or",
    "xor",
    "not",
    "nand",
    "nor",
    "xnor",
    "register",
    "input",
    "output",
  ].includes(kind);
}
export function GateSymbol({
  kind,
  height,
  tiny,
  light,
  zoom,
}: {
  kind: Kind;
  height: number;
  tiny: boolean;
  light: boolean;
  zoom: number;
}) {
  const inverted = ["not", "nand", "nor", "xnor"].includes(kind);
  const disjunction = ["or", "nor", "xor", "xnor"].includes(kind);
  const specialOutline = {
    register: "M15 8 H85 V92 H15 Z M15 28 L25 35 L15 42",
    input: "M16 28 H68 L84 50 L68 72 H16 Z",
    output: "M16 50 L32 28 H84 V72 H32 Z",
  };
  const register = kind === "register";
  const path =
    kind === "register" || kind === "input" || kind === "output"
      ? specialOutline[kind]
      : kind === "not"
        ? "M12 10 L82 50 L12 90 Z"
        : disjunction
          ? "M12 10 Q58 10 82 50 Q58 90 12 90 Q44 50 12 10"
          : "M12 10 H46 A36 40 0 0 1 46 90 H12 Z";
  const size = tiny ? NODE_WIDTH * 0.68 : register ? 128 : 100;
  const ratio = size / 100;
  const stroke = wireWidth(zoom);
  const left = (NODE_WIDTH - size) / 2;
  const top = (height - size) / 2;
  const inputs =
    kind === "input"
      ? []
      : register
        ? [20, 35, 50, 65, 80]
        : kind === "output" || kind === "not"
          ? [50]
          : [25, 75];
  const outputs =
    kind === "output"
      ? []
      : register
        ? [
            [85, 27],
            [97, 73],
          ]
        : [[kind === "input" ? 84 : inverted ? 94 : 82, 50]];
  return (
    <g
      className={tiny ? "node-gate-overview" : "node-gate"}
      fill="none"
      stroke={tiny ? "white" : "var(--node-tone)"}
      strokeWidth={stroke}
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      {(!tiny || light) && (
        <>
          {inputs.map((y, i) => {
            const anchor = (height * (i + 1)) / (inputs.length + 1);
            const t = (y - 10) / 80;
            const elbow = left - (register && (i === 1 || i === 3) ? 24 : 12);
            const x = disjunction
              ? 12 + 64 * t * (1 - t)
              : register
                ? i >= 3
                  ? 3
                  : 15
                : kind === "output"
                  ? 16
                  : 12;
            return (
              <path
                key={y}
                d={`M0 ${anchor} H${elbow} V${top + y * ratio} H${left + x * ratio}`}
              />
            );
          })}
          {outputs.map(([x, y], i) => {
            const at = (height * (i + 1)) / (outputs.length + 1);
            const end = register
              ? `H${left + size + 12} V${at} H${NODE_WIDTH}`
              : `H${NODE_WIDTH}`;
            return (
              <path
                key={y}
                d={`M${left + x * ratio} ${top + y * ratio} ${end}`}
              />
            );
          })}
        </>
      )}
      <g
        transform={`translate(${left},${top}) scale(${ratio})`}
        strokeWidth={stroke / ratio}
      >
        <path d={path} />
        {["xor", "xnor"].includes(kind) && <path d="M3 10 Q35 50 3 90" />}
        {inverted && <circle cx="88" cy="50" r="6" />}
        {register && (
          <>
            <circle cx="91" cy="73" r="6" />
            <circle cx="9" cy="65" r="6" />
            <circle cx="9" cy="80" r="6" />
          </>
        )}
        {register && zoom >= 0.4 && (
          <g
            className="schematic-pin-labels"
            textAnchor="middle"
            dominantBaseline="central"
          >
            <text x="31.5" y="20">
              D
            </text>
            <text x="69" y="27">
              Q
            </text>
            <text x="42.5" y="35">
              CLK
            </text>
            <text x="38" y="50">
              RST
            </text>
            <text x="38" y="65">
              P̅R̅
            </text>
            <text x="38" y="80">
              C̅L̅R̅
            </text>
            <text x="70" y="73">
              Q̅
            </text>
          </g>
        )}
      </g>
    </g>
  );
}
