# taskbar-system-bsk

Monitor de sistema leve em Rust para a barra de tarefas do Windows 11: CPU, memória, GPU, temperatura e rede na barra, e um painel completo (com disco e processos) a um clique. Painel inspirado no [omarchy-system-monitor](https://github.com/Harshith292002/omarchy-system-monitor) (Linux).

<p align="center"><strong>Português</strong> · <a href="README.en.md">English</a></p>

<p align="center">
  <img src="taskbar-system-bsk.png" alt="Painel do BSK System: cards de CPU, memória e temperatura, gráfico de CPU e memória, núcleos, GPU, rede, disco, capacidade dos volumes e processos" width="360">
</p>

---

**Baixar:** o `taskbar-system-bsk.exe` fica em [Releases](https://github.com/bsk-iT/taskbar-system-bsk/releases). Não precisa instalar.

- **Leve:** um único executável portátil (~530 KB), ~1,4 MB de RAM e ~0,02% de CPU parado.
- **Sem administrador e sem rede:** só APIs do próprio Windows; nada é enviado para lugar nenhum.
- **Honesto:** valor que o computador não informa aparece como "—", nunca como um 0 falso.

## Recursos

| Parte | Conteúdo |
|---|---|
| Barra | widget com CPU, RAM e rede (ou outro modo), cores de aviso e crítico, bandeja como alternativa, iniciar com o Windows, diagnóstico |
| Painel | cards de CPU, memória e temperatura, gráfico recente de CPU e memória, núcleos (P e E separados), GPU, rede, disco, capacidade dos volumes, processos |
| Tema | claro ou escuro conforme a barra do Windows, nas cores BSK (painel e menu) |
| Alertas | notificação quando CPU, memória ou temperatura ficam no nível crítico por 1 minuto |

## Uso

Abra `taskbar-system-bsk.exe` de uma pasta permanente. O widget aparece na barra de tarefas, ao lado da área de notificação. O executável não é assinado; o SmartScreen pode avisar (**Mais informações → Executar assim mesmo**). A versão release ativa **Iniciar com o Windows** por padrão; desative no menu se preferir.

| Na barra | Ação |
|---|---|
| Clique esquerdo | Abre ou fecha o painel |
| Clique direito | Menu: modo da barra, atualizar agora, intervalo, limiares, interface de rede, barra ou bandeja, alertas, iniciar com o Windows, copiar diagnóstico, sair |
| Clique do meio | Abre o Gerenciador de Tarefas |

O modo padrão da barra, **CPU + RAM + Rede**, mostra duas linhas: uso de CPU e memória em cima, download (↓) e upload (↑) embaixo. Outros modos: Adaptativo (o que estiver mais pressionado entre CPU e memória), CPU, Memória, GPU, Temperatura, CPU + Memória e Só ícone. CPU, memória e GPU ficam amarelos no limiar de aviso (80%) e vermelhos no crítico (95%), ambos configuráveis; no modo Temperatura os mesmos números valem em °C. A rede não muda de cor.

Se a barra estiver na vertical ou o widget não puder ser criado, o app usa um ícone na bandeja automaticamente. Outros widgets ao lado da área de notificação não são sobrepostos.

O painel e o menu abrem afastados da barra, junto ao widget (acima dele, ou abaixo se a barra estiver no topo), e fecham ao clicar fora ou com `Esc`. Por padrão, o painel atualiza a cada 2 s aberto e a barra a cada 5 s com ele fechado (menu **Intervalo**). GPU, VRAM e temperaturas aparecem só se o driver informar; os processos são coletados só com o painel aberto.

| Com o painel aberto | Ação |
|---|---|
| `R` | Atualizar |
| `B` | Abrir o Gerenciador de Tarefas |
| `Esc` | Fechar |

Picos isolados não disparam alerta: só o nível crítico mantido por 1 minuto inteiro.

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
taskbar-system-bsk.exe --list    mostra uma leitura completa no console e sai
taskbar-system-bsk.exe --quit    fecha a instância aberta
```

O diagnóstico fica em `%LOCALAPPDATA%\taskbar-system-bsk\diagnostics.log` (menu **Copiar diagnóstico**).

## Compilar

Requisitos: Rust (toolchain MSVC) e Visual Studio Build Tools com o Windows SDK.

```sh
cargo build --release
```

## Licença

[MIT](LICENSE).

Avisos de terceiros, incluindo os projetos de origem, em [NOTICE](NOTICE).
