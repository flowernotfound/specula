"""ハイライトの確認用の見本（Python）。"""

import os
from dataclasses import dataclass, field
from typing import Iterator, Optional

LIMIT = 0x10 + 1_000
RATIO = 3.14e-2


@dataclass
class Item:
    name: str
    count: int = 0
    tags: list[str] = field(default_factory=list)

    def bump(self, by: int = 1) -> int:
        """カウントを増やす。"""
        self.count += by
        return self.count

    @property
    def label(self) -> str:
        return f"{self.name}:{self.count!r:>5}"


def walk(root: str, *, hidden: bool = False) -> Iterator[str]:
    for base, dirs, files in os.walk(root):
        dirs[:] = [d for d in dirs if hidden or not d.startswith(".")]
        yield from (os.path.join(base, f) for f in files)


def find(items: list[Item], name: str) -> Optional[Item]:
    return next((item for item in items if item.name == name), None)


async def fetch(url: str, timeout=None, **kwargs):
    async with session.get(url) as response:
        return await response.text()


class Base:
    def __init__(self, *args, **kwargs):
        super().__init__()
        self.args = args


lam = lambda x, y=2: x ** y if x else -y
raw = r"\d+\s*" 'single' "double" b"bytes"
multi = """複数行の
文字列 {not_a_format}"""

try:
    result = 10 // 3 % 2
except (ValueError, TypeError) as error:
    print(f"failed: {error}")
else:
    pass
finally:
    del result

if __name__ == "__main__":
    items = [Item("a"), Item("b", 2, ["x"])]
    print(find(items, "b"), None, True, False)
