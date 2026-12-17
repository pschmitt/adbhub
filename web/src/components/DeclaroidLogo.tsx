/**
 * declaroid's own logo (from the declaroid repository, assets/logo.svg): the
 * Nix snowflake (NixOS artwork, CC-BY 4.0) in Nix blue and Android green
 * around the Android robot's head (Google, CC-BY 3.0). In colour on purpose,
 * so the Declaroid tab is recognisable among the line icons.
 */
const PETAL =
  "m 309.54892,-710.38827 122.19683,211.67512 -56.15706,0.5268 -32.6236,-56.8692 -32.85645,56.5653 -27.90237,-0.011 -14.29086,-24.6896 46.81047,-80.4901 -33.22946,-57.8257 z";

export function DeclaroidLogo({ size = 16 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 256 256" aria-hidden="true">
      <g transform="translate(128 128) scale(0.5) translate(-407.3 715.8)">
        <path transform="rotate(0 407.3 -715.8)" fill="#3ddc84" d={PETAL} />
        <path transform="rotate(60 407.3 -715.8)" fill="#5277c3" d={PETAL} />
        <path transform="rotate(120 407.3 -715.8)" fill="#3ddc84" d={PETAL} />
        <path transform="rotate(180 407.3 -715.8)" fill="#5277c3" d={PETAL} />
        <path transform="rotate(240 407.3 -715.8)" fill="#3ddc84" d={PETAL} />
        <path transform="rotate(300 407.3 -715.8)" fill="#5277c3" d={PETAL} />
      </g>
      <g transform="translate(128 141) scale(1.12)">
        <path d="M-25,0 A25,25 0 0 1 25,0 Z" fill="#3ddc84" />
        <path d="M-14,-20 L-21,-31 M14,-20 L21,-31" stroke="#3ddc84" stroke-width="4" stroke-linecap="round" />
        <circle cx="-10" cy="-9" r="3.2" fill="#fff" />
        <circle cx="10" cy="-9" r="3.2" fill="#fff" />
      </g>
    </svg>
  );
}
