// The example files on the start page, so a visitor can see Regrex at work
// without a file of their own. Each one finishes in a few seconds (a slow
// one says so) and says what Regrex should find in it. The files are in
// public/examples; the physics ones are 300-row samples of the AI Feynman
// tables (PMLB), and the track tables come from benchmarks/scripts.

export interface Example {
  /** File in public/examples. */
  file: string;
  /** A second file matched with the first one. */
  with?: string;
  title: string;
  /** What Regrex finds, in one line. */
  finds: string;
  /** Where the data comes from. */
  source: string;
  /** Takes about 20 seconds instead of a few. */
  slow?: boolean;
}

export interface ExampleGroup {
  title: string;
  examples: Example[];
}

export const EXAMPLES: ExampleGroup[] = [
  {
    title: "Business tables",
    examples: [
      {
        file: "invoices.csv",
        title: "60 invoices",
        finds: "subtotal = price × quantity, VAT at 21 %, and two rows with mistakes",
        source: "Made up for Regrex",
      },
      {
        file: "tax_change.csv",
        title: "A VAT rate that changes",
        finds: "vat = 0.21 × net, and 0.1 × net from 2023 on",
        source: "Made up for Regrex",
      },
      {
        file: "trains.csv",
        title: "Train timetable",
        finds: "delay from two times, and speed from distance and travel time",
        source: "Made up for Regrex",
      },
      {
        file: "two_rules.csv",
        title: "Two rules mixed",
        finds: "No formula: one holds on 60 % of the rows, shown as a near miss",
        source: "Made up for Regrex",
      },
    ],
  },
  {
    title: "Physics laws",
    examples: [
      {
        file: "potential_energy.csv",
        title: "Potential energy",
        finds: "target = m × g × z",
        source: "AI Feynman I.14.3 (PMLB)",
      },
      {
        file: "coulomb_field.csv",
        title: "Electric field of a charge",
        finds: "target = q1 / (4π · epsilon · r²)",
        source: "AI Feynman I.12.4 (PMLB)",
      },
      {
        file: "angular_momentum.csv",
        title: "Quantised angular momentum",
        finds: "target = n × h / (2π)",
        source: "AI Feynman III.12.43 (PMLB)",
      },
      {
        file: "gas_energy.csv",
        title: "Energy of an ideal gas",
        finds: "target = 3/2 × pr × V",
        source: "AI Feynman I.39.1 (PMLB)",
      },
      {
        file: "normal_curve.csv",
        title: "Normal distribution",
        finds: "target = exp(−theta²/2) / √(2π)",
        source: "AI Feynman I.6.2a (PMLB)",
      },
    ],
  },
  {
    title: "Tables with structure",
    examples: [
      {
        file: "track.csv",
        title: "Railway track",
        finds: "A formula per curve type, chainage from coordinates, a key made of two columns",
        source: "Synthetic: benchmarks/scripts/track.py, 450 m per track",
        slow: true,
      },
      {
        file: "track.csv",
        with: "switches.csv",
        title: "Track + switches",
        finds: "Each switch matched to the nearest track point, so its chainage is found",
        source: "Synthetic: benchmarks/scripts/switches.py, 16 switches",
      },
    ],
  },
  {
    title: "Real data",
    examples: [
      {
        file: "diamonds.csv",
        title: "500 diamonds",
        finds: "z = depth × (x + y) / 200, and 21 rows rounded differently",
        source: "ggplot2 diamonds sample",
        slow: true,
      },
      {
        file: "tips.csv",
        title: "Restaurant tips",
        finds: "Nothing: no column is computed from the others, and Regrex says so",
        source: "seaborn tips dataset",
      },
    ],
  },
];
