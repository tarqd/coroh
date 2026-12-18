import { PNG } from "pngjs";

// A 640-pixel dusk panorama. Keep the center valley open behind the player.
export function panorama() {
  let seed = 173;
  const random = () => (seed = (seed * 16807) % 2147483647) / 2147483647;
  const scene = new PNG({ width: 640, height: 360 });
  const rect = (x, y, w, h, color) => {
    const rgba = parseInt(color.slice(1) + "ff", 16);
    for (let row = Math.max(0, y); row < Math.min(360, y + h); row++) {
      for (let col = Math.max(0, x); col < Math.min(640, x + w); col++) {
        scene.data.writeUInt32BE(rgba, (row * 640 + col) * 4);
      }
    }
  };
  for (let i = 0; i < 340; i++) {
    const x = Math.floor(random() * 640),
      y = Math.floor(random() * 204);
    if (y < 34 && ((x > 50 && x < 130) || (x > 385 && x < 585))) continue;
    if (x > 145 && x < 495 && y > 33 && random() < 0.85) continue;
    rect(x, y, 1, 1, ["#635787", "#43395e", "#36314d", "#aa90de"][i % 4]);
  }
  for (const [x, y] of [
    [51, 82],
    [107, 49],
    [146, 139],
    [236, 26],
    [384, 32],
    [467, 117],
    [590, 72],
    [567, 132],
    [74, 165],
    [22, 116],
    [612, 36],
  ]) {
    rect(x - 2, y, 5, 1, "#9981cf");
    rect(x, y - 2, 1, 5, "#c0a3ff");
    rect(x, y, 1, 1, "#ffffff");
  }
  // Broken horizontal cloud banks, lit from beneath.
  for (const [x, y, width, c] of [
    [-12, 133, 102, 0],
    [70, 155, 64, 1],
    [21, 172, 74, 2],
    [530, 128, 129, 0],
    [492, 149, 87, 1],
    [578, 165, 100, 2],
    [117, 117, 36, 0],
    [462, 164, 88, 2],
    [14, 151, 28, 1],
  ]) {
    const color = ["#342456", "#55377e", "#81529c"][c];
    for (let i = 0; i < width;) {
      const step = Math.ceil(random() * 8);
      const height = Math.floor(
        Math.sin((Math.PI * i) / width) *
          (width / 10) *
          (1 + Math.cos(i / 6) * 0.28 + Math.sin(i / 11) * 0.35),
      );
      rect(x + i, y - height, step, height + 1, color);
      i += step;
    }
    rect(x + 6, y + 2, Math.floor(width * 0.6), 1, color);
    rect(x - 4, y + 4, Math.floor(width * 0.24), 1, color);
  }
  function pine(x, y, h, color) {
    rect(x, y - h, 1, h + 4, color);
    for (let i = 2; i < h; i++) {
      let w = Math.floor(
        i * 0.19 * (1 - ((i % Math.ceil(h / 6)) / h) * 2) + random() * 1.5,
      );
      if (i > h * 0.88) w = Math.floor((w * (h - i)) / (0.12 * h));
      rect(x - w, y - h + i, w * 2 + 1, 1, color);
    }
  }
  function ridge(points, base, light, tree) {
    let noise = 0;
    for (let i = 1; i < points.length; i++) {
      const [a, b] = points[i - 1],
        [c, d] = points[i];
      if (a > 210 && c < 430) continue;
      for (let x = a; x < c; x++) {
        noise = noise * 0.8 + random() * 2.6 - 1.3;
        const y = Math.round(b + ((d - b) * (x - a)) / (c - a) + noise);
        rect(x, y, 1, 360 - y, base);
        if (light && (d - b) * (x < 320 ? 1 : -1) > 0) {
          const h = Math.floor(random() * 5 + Math.sin(x * 0.41) * 3 + 6);
          rect(x, y, 1, h, light);
          if (random() < 0.6) rect(x, y + h + 2, 1, 2, light);
        }
        if (tree && random() < 0.25 && (x < 186 || x > 454))
          pine(x, y, Math.ceil(tree * (0.25 + 0.75 * random())), base);
      }
    }
  }
  ridge(
    [
      [0, 175],
      [20, 189],
      [46, 174],
      [60, 182],
      [80, 162],
      [90, 176],
      [98, 175],
      [150, 213],
      [320, 250],
      [461, 192],
      [511, 183],
      [528, 188],
      [561, 163],
      [580, 177],
      [600, 167],
      [640, 186],
    ],
    "#563786",
    "#8551ae",
  );
  ridge(
    [
      [0, 177],
      [20, 165],
      [28, 168],
      [63, 201],
      [81, 192],
      [125, 223],
      [320, 290],
      [510, 210],
      [563, 195],
      [574, 199],
      [619, 161],
      [640, 180],
    ],
    "#362467",
    "#553786",
  );
  ridge(
    [
      [0, 196],
      [48, 214],
      [64, 212],
      [140, 241],
      [320, 290],
      [495, 245],
      [551, 213],
      [580, 211],
      [640, 189],
    ],
    "#241b4c",
    null,
    9,
  );
  ridge(
    [
      [0, 210],
      [48, 226],
      [125, 274],
      [320, 310],
      [493, 264],
      [578, 239],
      [640, 210],
    ],
    "#161332",
    null,
    21,
  );
  ridge(
    [
      [0, 245],
      [55, 266],
      [117, 292],
      [320, 320],
      [513, 297],
      [595, 260],
      [640, 237],
    ],
    "#0b0a19",
    null,
    30,
  );
  for (const [x, y, h] of [
    [3, 257, 76],
    [24, 267, 64],
    [44, 272, 43],
    [59, 285, 60],
    [92, 296, 38],
    [562, 294, 43],
    [592, 289, 70],
    [608, 272, 46],
    [626, 260, 81],
    [636, 263, 54],
  ])
    pine(x, y, h, "#0b0a19");
  return PNG.sync.write(scene);
}
