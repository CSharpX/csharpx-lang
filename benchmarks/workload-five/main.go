package main

import (
	"bufio"
	"fmt"
	"os"
	"runtime"
	"strconv"
	"strings"
)

type totals struct {
	requests, clientErrors, serverErrors int64
	bytes, micros, peakMicros            int64
}

func main() {
	if len(os.Args) > 1 {
		switch os.Args[1] {
		case "--empty":
			return
		case "--maxprocs":
			fmt.Println(runtime.GOMAXPROCS(0))
			return
		}
	}

	routes := make(map[string]*totals)
	input := bufio.NewScanner(os.Stdin)
	for input.Scan() {
		route, rest, first := strings.Cut(input.Text(), "\t")
		statusField, rest, second := strings.Cut(rest, "\t")
		bytesField, microsField, third := strings.Cut(rest, "\t")
		if !first || !second || !third {
			os.Exit(2)
		}

		status, statusErr := strconv.ParseInt(statusField, 10, 32)
		size, sizeErr := strconv.ParseInt(bytesField, 10, 32)
		micros, microsErr := strconv.ParseInt(microsField, 10, 32)
		if statusErr != nil || sizeErr != nil || microsErr != nil {
			os.Exit(2)
		}

		row := routes[route]
		if row == nil {
			row = &totals{}
			routes[route] = row
		}
		row.requests++
		if status >= 500 {
			row.serverErrors++
		} else if status >= 400 {
			row.clientErrors++
		}
		row.bytes += size
		row.micros += micros
		if micros > row.peakMicros {
			row.peakMicros = micros
		}
	}
	if input.Err() != nil {
		os.Exit(1)
	}

	output := bufio.NewWriter(os.Stdout)
	for route, row := range routes {
		fmt.Fprintf(output, "%s\t%d\t%d\t%d\t%d\t%d\t%d\n", route, row.requests,
			row.clientErrors, row.serverErrors, row.bytes, row.micros, row.peakMicros)
	}
	if output.Flush() != nil {
		os.Exit(1)
	}
}
