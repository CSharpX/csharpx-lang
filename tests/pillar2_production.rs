//! End-to-end production tests for Pillar 2:
//! - char, sbyte, short, ushort, and exact 128-bit base-10 decimal
//! - struct custom constructors, instance/static methods, properties, readonly struct
//! - Nullable value types T? (int?, decimal?, Guid?, DateTimeOffset?, custom struct?)
//! - HashSet<T> (initializers, foreach, set ops, LINQ ToHashSet/Where/Sum)
//! - StringBuilder
//! - TimeSpan, DateTime, DateTimeOffset, Guid
//! - Regex (IsMatch, Match groups, Matches, Replace $1, Split, IgnoreCase/Multiline)
//! - Environment & Process (argv execution, stdout/stderr capture, env vars)
//! - Instance async methods (on classes, records, and structs) & Channel<Record> / ConcurrentQueue<Record>

use std::{fs, process::Command};

fn run_csxx(src: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("App.csxx");
    fs::write(&file, src).unwrap();
    for flag in [None, Some("--release")] {
        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .arg("run")
            .arg(&file)
            .args(flag)
            .env("CSXX_GC_STRESS", "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "profile={flag:?} failed:\n{stderr}");
        let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
        if flag.is_some() {
            return stdout;
        }
    }
    unreachable!()
}

#[test]
fn scalars_decimal_structs_and_nullable_value_types() {
    let out = run_csxx(
        r#"using System;
using System.Linq;

char ch = 'A';
sbyte sb = -120;
short sh = -32000;
ushort us = 65000;
Console.WriteLine($"{ch}:{char.ToLowerInvariant(ch)}:{char.IsDigit('9')}:{sb}:{sh}:{us}");

// Exact financial decimal arithmetic: 0.1m + 0.2m == 0.3m!
decimal a = 0.1m;
decimal b = 0.2m;
decimal sum = a + b;
decimal tax = decimal.Parse("19.99") * 1.075m;
var prices = new decimal[] { 10.50m, 20.25m, 5.25m };
Console.WriteLine($"{sum == 0.3m}:{sum}:{tax:F4}:{prices.Sum()}");

// Custom struct constructors, methods, properties, and T?
var m1 = new Money(12.50m, "USD");
var m2 = m1.AddAmount(7.50m);
Money? opt = null;
Console.WriteLine($"{opt.HasValue}:{opt ?? m2}");
opt = m2;
if (opt is Money unwrapped)
{
    Console.WriteLine($"matched:{unwrapped.Amount}:{unwrapped.Currency}");
}

int? n = null;
n ??= 42;
int? m = 42;
Console.WriteLine($"{n == m}:{n.GetValueOrDefault()}:{((int?)null)?.ToString() ?? "none"}");

public readonly struct Money
{
    public decimal Amount { get; }
    public string Currency { get; }

    public Money(decimal amount, string currency)
    {
        Amount = amount;
        Currency = currency;
    }

    public Money AddAmount(decimal delta) => new Money(Amount + delta, Currency);

    public override string ToString() => $"{Currency} {Amount:F2}";
}
"#,
    );
    assert_eq!(
        out,
        "A:a:True:-120:-32000:65000\n\
         True:0.3:21.4892:36.00\n\
         False:USD 20.00\n\
         matched:20.00:USD\n\
         True:42:none\n"
    );
}

#[test]
fn stdlib_hashset_stringbuilder_time_guid_regex_env_and_process() {
    let out = run_csxx(
        r#"using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Linq;
using System.Text;
using System.Text.RegularExpressions;

if (args.Length == 2 && args[0] == "--child-echo")
{
    Console.WriteLine(args[1]);
    return;
}

// HashSet<T> + collection initializer + LINQ
var tags = new HashSet<string> { "cloud", "aot", "cloud", "web" };
tags.UnionWith(new string[] { "ffi", "aot" });
tags.Remove("web");
var sorted = tags.OrderBy(x => x).ToArray();
Console.WriteLine($"{tags.Count}:{string.Join(",", sorted)}");

var evens = new int[] { 2, 4, 2, 6, 4 }.Where(x => x > 2).ToHashSet();
Console.WriteLine($"evens={evens.Count}:{evens.Contains(4)}:{evens.Contains(2)}");

// StringBuilder
var sb = new StringBuilder();
sb.Append("item=").Append(7).Append(',').Append(12.34m).AppendLine("!");
Console.Write(sb.ToString());

// TimeSpan, DateTime, DateTimeOffset, Guid
var ts = TimeSpan.FromMinutes(90) + TimeSpan.FromSeconds(15);
var dto = DateTimeOffset.Parse("2026-05-01T10:30:00+08:00");
var later = dto + ts;
var diff = later - dto;
DateTimeOffset? maybeDto = later;
Console.WriteLine($"{ts}:{later.ToUniversalTime().ToString("s")}:{diff == ts}:{maybeDto.HasValue}");

Guid g1 = Guid.NewGuid();
Guid g2 = Guid.Parse(g1.ToString("B"));
Guid? gOpt = g1;
var gSet = new HashSet<Guid> { g1, g2 };
Console.WriteLine($"guid:{g1 == g2}:{g1 != Guid.Empty}:{gSet.Count}:{gOpt == g2}");

// Regex
var rx = new Regex(@"([a-z]+)=(\d+)", RegexOptions.IgnoreCase);
var matches = rx.Matches("Port=8080, Workers=16");
var replaced = rx.Replace("Port=8080, Workers=16", "$1:[$2]");
var parts = Regex.Split("a, b;  c", @"[,;]\s*");
Console.WriteLine($"rx:{matches.Length}:{matches[0].Groups[1]}:{matches[1].Groups[2]}:{replaced}:{string.Join("|", parts)}");

// Environment & Process
Environment.SetEnvironmentVariable("CSXX_P2_KEY", "ok_val");
Console.WriteLine($"env:{Environment.GetEnvironmentVariable("CSXX_P2_KEY")}:{Environment.ProcessorCount >= 1}:{Environment.ProcessId > 0}");
Environment.SetEnvironmentVariable("CSXX_P2_KEY", null);
Console.WriteLine($"cleared:{Environment.GetEnvironmentVariable("CSXX_P2_KEY") == null}");

var psi = new ProcessStartInfo(Environment.GetCommandLineArgs()[0]);
psi.ArgumentList.Add("--child-echo");
psi.ArgumentList.Add("subproc-ok");
var proc = Process.Run(psi);
Console.WriteLine($"proc:{proc.ExitCode}:{proc.StandardOutput.Trim()}");
"#,
    );
    assert_eq!(
        out,
        "3:aot,cloud,ffi\n\
         evens=2:True:False\n\
         item=7,12.34!\n\
         01:30:15:2026-05-01T04:00:15Z:True:True\n\
         guid:True:True:1:True\n\
         rx:2:Port:16:Port:[8080], Workers:[16]:a|b|c\n\
         env:ok_val:True:True\n\
         cleared:True\n\
         proc:0:subproc-ok\n"
    );
}

#[test]
fn instance_async_methods_and_immutable_record_channels() {
    let out = run_csxx(
        r#"using System;
using System.Collections.Concurrent;
using System.Threading.Channels;
using System.Threading.Tasks;

var ch = Channel.CreateBounded<OrderCommand>(4);
var audit = new ConcurrentQueue<OrderReceipt>();
var svc = new BillingService("STRIPE", 0.10m);
var calc = new FeeAdder(1.50m);

var producer = Task.Run(async () =>
{
    await ch.Writer.WriteAsync(new OrderCommand(Guid.Parse("11111111-2222-3333-4444-555555555555"), 100.00m, 10, new CustomerInfo("Alice")));
    await ch.Writer.WriteAsync(new OrderCommand(Guid.Parse("66666666-7777-8888-9999-aaaaaaaaaaaa"), 50.00m, null, new CustomerInfo("Bob")));
    ch.Writer.Complete();
});

decimal grandTotal = 0m;
while (await ch.Reader.WaitToReadAsync())
{
    while (ch.Reader.TryRead(out OrderCommand cmd))
    {
        OrderReceipt receipt = await svc.ChargeAsync(cmd);
        decimal withFee = await calc.ApplyAsync(receipt.Total);
        grandTotal += withFee;
        audit.Enqueue(receipt);
    }
}
await producer;

var snap = audit.ToArray();
Console.WriteLine($"{snap.Length}:{snap[0].Buyer}:{snap[0].Total}:{snap[1].Buyer}:{snap[1].Total}:{grandTotal}");

public sealed record CustomerInfo(string Name);
public sealed record OrderCommand(Guid OrderId, decimal Subtotal, int? DiscountPct, CustomerInfo Customer);
public sealed record OrderReceipt(string Gateway, string Buyer, decimal Total);

public sealed class BillingService
{
    private readonly string gateway;
    private readonly decimal taxRate;

    public BillingService(string gateway, decimal taxRate)
    {
        this.gateway = gateway;
        this.taxRate = taxRate;
    }

    public async Task<OrderReceipt> ChargeAsync(OrderCommand cmd)
    {
        await Task.Delay(1);
        decimal discounted = cmd.Subtotal;
        if (cmd.DiscountPct is int pct)
        {
            discounted = discounted - (discounted * (decimal)pct / 100m);
        }
        decimal finalTotal = discounted + (discounted * taxRate);
        return new OrderReceipt(gateway, cmd.Customer.Name, finalTotal);
    }
}

public readonly struct FeeAdder
{
    private readonly decimal fee;
    public FeeAdder(decimal fee) { this.fee = fee; }

    public async Task<decimal> ApplyAsync(decimal amount)
    {
        await Task.Delay(1);
        return amount + fee;
    }
}
"#,
    );
    assert_eq!(out, "2:Alice:99.0000:Bob:55.0000:157.0000\n");
}
