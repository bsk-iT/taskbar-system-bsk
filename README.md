# taskbar-system-bsk

Monitor de sistema leve em Rust para a barra de tarefas do Windows 11: CPU, memória, GPU, temperatura, rede e disco, com um painel completo a um clique.

- **Leve:** um único executável portátil (~640 KB), ~1,4 MB de RAM e ~0,02% de CPU parado.
- **Sem administrador e sem rede:** só APIs do próprio Windows; nada é enviado para lugar nenhum.
- **Honesto:** valor que o computador não informa aparece como "—", nunca como um 0 falso.

## Instalação e uso

1. Baixe o `taskbar-system-bsk.exe` da [última release](https://github.com/bsk-iT/taskbar-system-bsk/releases/latest).
2. Coloque-o em uma pasta permanente e execute.

O executável não é assinado; o SmartScreen pode avisar (**Mais informações → Executar assim mesmo**). A versão release ativa **Iniciar com o Windows** por padrão; desative no menu se preferir.

| Ação | Resultado |
|---|---|
| Clique esquerdo | Abre/fecha o painel |
| Clique direito | Menu (modo da barra, intervalos, limiares, interface de rede...) |
| Clique do meio | Abre o Gerenciador de Tarefas |
| `R` / `B` / `Esc` com o painel aberto | Atualizar / Gerenciador de Tarefas / fechar |

### Barra

O modo padrão, **CPU + RAM + Rede**, mostra duas linhas: uso de CPU e memória em cima, download (↓) e upload (↑) embaixo. Outros modos: Adaptativo (o que estiver mais pressionado entre CPU e memória), CPU, Memória, GPU, Temperatura, CPU + Memória e Só ícone. Cada valor fica amarelo no limiar de aviso (80%) e vermelho no crítico (95%), ambos configuráveis.

Se a barra estiver na vertical ou o widget não puder ser criado, o app usa um ícone na bandeja automaticamente. Outros widgets ao lado da área de notificação não são sobrepostos.

### Painel

- Cabeçalho com tempo ligado e carga média.
- Cards de CPU, memória e temperatura.
- Gráfico de CPU e memória dos últimos 2 minutos.
- Uso por núcleo (com P-cores e E-cores separados em processadores híbridos Intel).
- GPU: uso, temperatura e VRAM, cada um mostrado só se o driver informar.
- Rede (interface da rota padrão ou escolhida) com gráfico espelhado de subida/descida.
- Disco: leitura, escrita e temperatura do SSD.
- Capacidade de cada volume e do arquivo de paginação.
- Processos que mais usam CPU e memória (coletados só com o painel aberto).

O painel atualiza a cada 2 s aberto e a barra a cada 5 s fechada.

### Alertas

Uma notificação aparece quando CPU, memória ou temperatura ficam no nível crítico por 1 minuto inteiro. Picos isolados não disparam alerta.

## De onde vêm os números

| Métrica | Fonte |
|---|---|
| CPU total e por núcleo | `NtQuerySystemInformation` |
| Frequência | Contadores `Processor Information` |
| Memória / arquivo de paginação | `GlobalMemoryStatusEx` / `Paging File` |
| Carga média | Média móvel 1/5/15 min da fila do processador (o Windows não tem load average) |
| Rede | `GetIfTable2` + rota padrão |
| Disco | Contadores `PhysicalDisk`; temperatura via consulta de armazenamento |
| GPU | Contadores `GPU Engine` e `GPU Adapter Memory` (os mesmos do Gerenciador de Tarefas); temperatura via WDDM |
| Processos | `NtQuerySystemInformation` |

A temperatura da CPU não é lida: o Windows só a entrega por meio de um driver de kernel com administrador. O card de temperatura usa a GPU (ou o SSD) nesse caso.

## Linha de comando

```text
taskbar-system-bsk.exe --list    Mostra uma leitura completa no console e sai.
taskbar-system-bsk.exe --quit    Fecha a instância em execução.
```

O diagnóstico fica em `%LOCALAPPDATA%\taskbar-system-bsk\diagnostics.log` (menu **Copiar diagnóstico**).

## Compilar

Requisitos: Rust (toolchain MSVC) e Visual Studio Build Tools com o Windows SDK.

```sh
cargo build --release
```

## Licença

[MIT](LICENSE). Avisos de terceiros em [NOTICE](NOTICE).
