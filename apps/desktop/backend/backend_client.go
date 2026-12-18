package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os/exec"
	"strings"
	"time"
)

type backendFailure struct {
	Code    string `json:"code"`
	Message string `json:"message"`
}

func (e *backendFailure) Error() string { return e.Message }

type backendClient struct {
	cli string
}

func (b backendClient) run(ctx context.Context, action string, input []byte) ([]byte, error) {
	cmd := exec.CommandContext(ctx, b.cli, "desktop", action)
	hideConsole(cmd)
	cmd.Stdin = bytes.NewReader(input)
	cmd.WaitDelay = 2 * time.Second
	out, err := cmd.Output()
	if err != nil {
		if ctx.Err() != nil {
			return nil, ctx.Err()
		}
		var exit *exec.ExitError
		if errors.As(err, &exit) && len(exit.Stderr) > 0 {
			var failure backendFailure
			if json.Unmarshal(exit.Stderr, &failure) == nil && failure.Code != "" {
				return nil, &failure
			}
			return nil, errors.New(strings.TrimSpace(string(exit.Stderr)))
		}
		return nil, fmt.Errorf("调用 Wayloom 后端失败: %w", err)
	}
	return out, nil
}

func (b backendClient) stream(ctx context.Context, operation string, request json.RawMessage, progress func(json.RawMessage)) (json.RawMessage, error) {
	cmd := exec.CommandContext(ctx, b.cli, "desktop", operation+"-stream")
	hideConsole(cmd)
	cmd.Stdin = bytes.NewReader(request)
	var diagnostics bytes.Buffer
	cmd.Stderr = &diagnostics
	stream, err := cmd.StdoutPipe()
	if err != nil {
		return nil, err
	}
	if err = cmd.Start(); err != nil {
		return nil, err
	}
	decoder := json.NewDecoder(stream)
	var result json.RawMessage
	for {
		var packet json.RawMessage
		err = decoder.Decode(&packet)
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			_ = cmd.Process.Kill()
			_ = cmd.Wait()
			return nil, err
		}
		var final struct {
			Done   bool
			Result json.RawMessage
		}
		if err = json.Unmarshal(packet, &final); err != nil {
			_ = cmd.Process.Kill()
			_ = cmd.Wait()
			return nil, err
		}
		if final.Done {
			result = final.Result
		} else {
			progress(packet)
		}
	}
	if err = cmd.Wait(); err != nil {
		var failure backendFailure
		if json.Unmarshal(diagnostics.Bytes(), &failure) == nil && failure.Code != "" {
			return nil, &failure
		}
		return nil, fmt.Errorf("%s 进程退出: %w", operation, err)
	}
	if result == nil {
		return nil, fmt.Errorf("%s 进程没有返回结果", operation)
	}
	return result, nil
}

func (b backendClient) text(ctx context.Context, action string, input []byte) (string, error) {
	out, err := b.run(ctx, action, input)
	return strings.TrimSpace(string(out)), err
}
