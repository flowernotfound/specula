// ハイライトの確認用の見本（Go）。
package main

import (
	"errors"
	"fmt"
	"strings"
)

const (
	Limit  = 100
	Prefix = "item-"
)

type Shape interface {
	Area() float64
	Name() string
}

type Rect struct {
	W, H float64 `json:"size"`
	tag  string
}

func (r Rect) Area() float64 { return r.W * r.H }
func (r Rect) Name() string  { return "rect" }

type Stack[T any] struct {
	items []T
}

func (s *Stack[T]) Push(v T) { s.items = append(s.items, v) }

func (s *Stack[T]) Pop() (T, error) {
	var zero T
	if len(s.items) == 0 {
		return zero, errors.New("empty")
	}
	v := s.items[len(s.items)-1]
	s.items = s.items[:len(s.items)-1]
	return v, nil
}

func describe(s Shape) string {
	switch v := s.(type) {
	case Rect:
		return fmt.Sprintf("%s %.2f %v", v.Name(), v.Area(), v)
	default:
		return "unknown"
	}
}

func worker(ch <-chan int, done chan<- struct{}) {
	defer close(done)
	for n := range ch {
		if n%2 == 0 {
			continue
		}
		fmt.Println(strings.Repeat("*", n), 0x1F, 1e3, 'a', `raw
string`)
	}
}

func main() {
	var shapes []Shape = []Shape{Rect{W: 2, H: 3}}
	for i, s := range shapes {
		fmt.Println(i, describe(s))
	}
	ch := make(chan int)
	done := make(chan struct{})
	go worker(ch, done)
	ch <- 3
	close(ch)
	<-done
	stack := &Stack[string]{}
	stack.Push("x")
	_, _ = stack.Pop()
}
