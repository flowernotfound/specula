// ハイライトの確認用の見本（TSX）。

import React, { useState } from "react";

interface Props {
  label: string;
  items: ReadonlyArray<{ id: number; name: string }>;
  onPick?: (id: number) => void;
}

const shadow = "outer";

export function List({ label, items, onPick }: Props): JSX.Element {
  const [selected, setSelected] = useState<number | null>(null);
  const shadow = items.length;

  const pick = (id: number) => {
    setSelected(id);
    onPick?.(id);
  };

  return (
    <section className="list" data-count={shadow}>
      <h2>{label}</h2>
      {items.map((item) => (
        <button
          key={item.id}
          className={item.id === selected ? "on" : "off"}
          onClick={() => pick(item.id)}
        >
          {item.name} ({`#${item.id}`})
        </button>
      ))}
      <>
        <input type="text" disabled />
        {selected !== null && <p>選択: {selected}</p>}
      </>
    </section>
  );
}

const topHandler = (x: number): number => x * 2;

function localFunctions(list: number[], window: number): number[] {
  const handler = (x: number): number => x + 1;
  const document = list[0];
  return list.map(handler).map(topHandler).concat(document, window);
}

function Generic<T extends { id: number }>(props: { value: T }) {
  return <span>{props.value.id}</span>;
}

export default List;
